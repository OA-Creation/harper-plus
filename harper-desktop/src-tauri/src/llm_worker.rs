use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    future::{poll_fn, ready},
    pin::{Pin, pin},
    sync::{
        Arc, Mutex as StdMutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    task::Poll,
    time::{Duration, Instant},
};

use harper_ai_client::{AiClient, KeyStore, Transport};
use harper_core::{
    Dialect, Document, IgnoredLints, Span,
    linting::Lint,
    spell::{Dictionary, MutableDictionary},
};
use harper_llm::{
    CursorSentence, LLM_ORIGIN_TAG, LlmChecker, LlmConfig, LlmTransport, Lookup, Sentence,
    fix_all::{LlmSentence, LlmState},
    sentence_at_cursor, sentences,
};
use tokio::{
    runtime::{Builder, Runtime},
    sync::{Mutex, watch},
    task::JoinHandle,
    time::timeout,
};

use crate::ai_services::{
    AiServices, AiSource, GatedTransport, ServiceTransport, Stop, check_missing,
};
use crate::ai_status::AiServiceState;
use crate::config::AiServiceEntry;
use crate::rewrite_worker::{RewriteView, RewriteWorker};

const CHECK_DEBOUNCE: Duration = Duration::from_millis(600);
/// A last sentence without final punctuation may still grow, so it waits for longer.
const UNFINISHED_DEBOUNCE: Duration = Duration::from_secs(2);
/// The time between two checks of unfinished sentences, because the same one may be sent again
/// after each change to it.
const UNFINISHED_INTERVAL: Duration = Duration::from_secs(8);
/// Longer texts are not sent, to limit the cost of opening a large document.
const MAX_TEXT_BYTES: usize = 16_000;
const MAX_FAILED_TEXTS: usize = 32;
/// How long a check waits until its text is read again. That happens many times a second.
const READ_LIMIT: Duration = Duration::from_secs(2);

pub type FailedTexts = Arc<StdMutex<BTreeSet<String>>>;
type TransportFactory<T> = Box<dyn Fn(&AiServiceEntry) -> Option<T>>;

pub struct LlmCheckRequest<'a> {
    pub text: &'a str,
    /// The delay of the local lints, which must exist first because they win over AI lints.
    pub local_debounce: Duration,
    /// Those that may get the text, in their order.
    pub services: &'a [AiServiceEntry],
    /// Tells when a key was saved or deleted.
    pub key_changes: u64,
    pub dialect: Dialect,
    pub dictionary: &'a MutableDictionary,
}

/// Everything a cached answer depends on besides the sentence.
#[derive(PartialEq)]
struct CheckerInputs {
    services: Vec<AiServiceEntry>,
    dialect: Dialect,
    dictionary: MutableDictionary,
}

/// Whether a check may still send text. Asked away from the event loop, which may be too busy to
/// cancel the check.
pub trait SendPermission: Send + Sync + 'static {
    /// Answers at once from what is known.
    fn still_given(&self) -> bool;

    /// Finds out anew. Every request waits for this.
    fn confirm(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(ready(self.still_given()))
    }

    /// Like [`Self::confirm`], before the text goes to another service than the one that the check
    /// started with. That was long ago, so the app, the field and the settings count too.
    fn confirm_switch(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.confirm()
    }
}

impl<F: Fn() -> bool + Send + Sync + 'static> SendPermission for F {
    fn still_given(&self) -> bool {
        self()
    }
}

#[derive(Debug, thiserror::Error)]
#[error("checking may no longer be allowed")]
pub struct NotConfirmed;

/// Lets a check whose text was replaced finish its request, but not start another one.
pub struct UntilReplaced {
    pub permission: Arc<dyn SendPermission>,
    /// Changes each time the event loop finds the same text again, with the settings of that time.
    pub reads: watch::Receiver<()>,
    pub replaced: Arc<AtomicBool>,
}

impl SendPermission for UntilReplaced {
    fn still_given(&self) -> bool {
        self.permission.still_given()
    }

    fn confirm(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        let replaced = || self.replaced.load(Ordering::SeqCst);
        Box::pin(async move { !replaced() && self.permission.confirm().await && !replaced() })
    }

    fn confirm_switch(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            let mut reads = self.reads.clone();
            reads.mark_unchanged();
            // The event loop may be busy and not know yet that the user went on.
            matches!(timeout(READ_LIMIT, reads.changed()).await, Ok(Ok(()))) && self.confirm().await
        })
    }
}

struct Checked {
    document: Document,
    lints: Vec<Lint>,
    /// Which service answered for each sentence.
    services: Vec<(Span<char>, usize)>,
    /// Sentences whose answer is still on its way, or that wait for their own check.
    pending: Vec<String>,
    /// The check stopped before the end without a failure, and may start again.
    interrupted: bool,
    /// The request failed for another reason than the key, so some sentences have no answer.
    failed: bool,
    /// The last sentence, when this check left it out because it has no final punctuation.
    unfinished: Option<String>,
    /// The sentences without an answer when the check failed.
    unanswered: Vec<String>,
    /// The sentences of the request that is next or on its way.
    asked: Vec<String>,
}

/// What the AI check knows about one sentence.
#[derive(Debug, PartialEq)]
pub enum Corrections {
    /// The check waits for a longer pause or for its turn.
    NotStarted,
    Running,
    Failed,
    /// The sentence after its corrections.
    Known(String),
}

/// A running or finished check. Dropping it aborts the request and discards its results.
struct Check {
    task: JoinHandle<()>,
    results: Receiver<Checked>,
    /// Whether it includes a last sentence without final punctuation.
    with_unfinished: bool,
    /// Whether its text was replaced. See [`UntilReplaced`].
    replaced: Arc<AtomicBool>,
}

impl Check {
    fn is_running(&self) -> bool {
        !self.task.is_finished()
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Also the sentences without final punctuation.
fn every_sentence(text: &str, config: &LlmConfig) -> Vec<Sentence> {
    let config = LlmConfig {
        complete_sentences_only: false,
        ..config.clone()
    };
    sentences(&Document::new_markdown_default_curated(text), &config)
}

struct CurrentText {
    text: String,
    /// The sentences that get checked, once "Fix all" has asked for them.
    sentences: OnceCell<Vec<Sentence>>,
    since: Instant,
    /// Whether `send` may check this text.
    prepared: bool,
    check: Option<Check>,
    latest: Option<Checked>,
}

impl CurrentText {
    fn sentences(&self, config: &LlmConfig) -> &[Sentence] {
        self.sentences.get_or_init(|| {
            let end = self.text.trim_end().chars().count();
            let mut sentences = every_sentence(&self.text, config);
            // The last sentence has its own check when it has no final punctuation.
            sentences.retain(|sentence| sentence.complete || sentence.span.end >= end);
            sentences
        })
    }

    /// Whether a sentence still needs its check, as far as the received results tell. The end of
    /// the task alone says nothing about the sentences that it left out.
    fn has_more_to_check(&self) -> bool {
        self.check.is_none()
            || self
                .latest
                .as_ref()
                .is_none_or(|checked| !checked.pending.is_empty())
    }

    fn corrections(&self, at: &CursorSentence) -> Corrections {
        let without_answer = match &self.check {
            Some(check) if check.is_running() && (at.checked.complete || check.with_unfinished) => {
                Corrections::Running
            }
            _ => Corrections::NotStarted,
        };
        let Some(checked) = &self.latest else {
            return without_answer;
        };
        let contains = |list: &[String]| list.contains(&at.checked.text);
        if contains(&checked.unanswered) {
            return Corrections::Failed;
        }
        if contains(&checked.pending) {
            return without_answer;
        }
        let mut lints: Vec<&Lint> = checked
            .lints
            .iter()
            .filter(|lint| lint.span.start >= at.span.start && lint.span.end <= at.span.end)
            .collect();
        lints.sort_by_key(|lint| std::cmp::Reverse(lint.span.start));
        let mut corrected = at.text.chars().collect();
        for lint in lints {
            if let Some(suggestion) = lint.suggestions.first() {
                suggestion.apply(
                    lint.span.pulled_by(at.span.start).unwrap_or(lint.span),
                    &mut corrected,
                );
            }
        }
        Corrections::Known(corrected.into_iter().collect())
    }

    /// Takes the newest results. An interrupted check starts again once the text has waited anew.
    fn receive(&mut self) {
        if let Some(check) = &self.check
            && let Some(checked) = check.results.try_iter().last()
        {
            if checked.interrupted {
                self.check = None;
                self.since = Instant::now();
            }
            self.latest = Some(checked);
        }
    }
}

/// A check of an earlier text whose request goes on, because its answers are still useful. They
/// only go to the cache.
struct KeptCheck {
    check: Check,
    asked: Vec<String>,
}

impl KeptCheck {
    fn new(mut old: CurrentText) -> Option<Self> {
        old.receive();
        let check = old.check.take()?;
        check.replaced.store(true, Ordering::SeqCst);
        let asked = old.latest?.asked;
        Some(Self { check, asked })
    }

    fn is_useful(&self, text: &str, config: &LlmConfig) -> bool {
        every_sentence(text, config)
            .iter()
            .any(|sentence| self.asked.contains(&sentence.text))
    }
}

/// Runs AI checks away from the highlighter event loop.
///
/// The highlighter reads one editor at a time, so only the latest text is tracked. Answers are
/// cached per sentence, and returning to an earlier text does not send its sentences again.
pub struct LlmWorker<T: ServiceTransport> {
    runtime: Runtime,
    make_transport: TransportFactory<T>,
    inputs: Option<CheckerInputs>,
    // A check holds this lock during its request, and aborting it releases the lock. Only the check
    // of a newer text waits for it, so there is one request at a time.
    checker: Option<Arc<Mutex<LlmChecker<GatedTransport<T>>>>>,
    /// Splits sentences the way the checker does.
    config: LlmConfig,
    current: Option<CurrentText>,
    kept: Option<KeptCheck>,
    /// Texts whose request failed since the last success. Survives `cancel`, so that switching
    /// apps during an outage does not send them again.
    failed_texts: FailedTexts,
    services: Option<Arc<AiServices<T>>>,
    key_changes: u64,
    /// See [`UntilReplaced`].
    reads: watch::Sender<()>,
    /// When the last check of an unfinished sentence started.
    last_unfinished: Option<Instant>,
    pub rewrites: RewriteWorker<T>,
}

impl<T: ServiceTransport> LlmWorker<T> {
    pub fn new(make_transport: impl Fn(&AiServiceEntry) -> Option<T> + 'static) -> Self {
        Self {
            runtime: Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("harper-ai-checker")
                .enable_all()
                .build()
                .expect("failed to start the AI checker runtime"),
            make_transport: Box::new(make_transport),
            inputs: None,
            checker: None,
            config: LlmConfig::default(),
            current: None,
            kept: None,
            failed_texts: FailedTexts::default(),
            services: None,
            key_changes: 0,
            reads: watch::Sender::default(),
            last_unfinished: None,
            rewrites: RewriteWorker::new(),
        }
    }

    /// Returns the AI lints known so far for `text`, and prepares its check once it stops changing.
    /// Only `send` starts the check, because this runs while another app is being read, when a
    /// switch of the input source may not be visible yet.
    ///
    /// A failed text is not sent again until the settings change or another text succeeds, so that
    /// an outage does not cause a stream of requests.
    ///
    /// A last sentence without final punctuation gets its own check after a longer pause.
    pub fn lints(&mut self, request: LlmCheckRequest<'_>, ignored: &IgnoredLints) -> Vec<Lint> {
        if request.services.is_empty()
            && let Some(services) = &self.services
        {
            services.stop_loads();
        }
        if request.services.is_empty() || request.text.len() > MAX_TEXT_BYTES {
            self.cancel();
            return Vec::new();
        }
        self.refresh_checker(&request);
        if self.checker.is_none() {
            return Vec::new();
        }

        if self
            .current
            .as_ref()
            .is_none_or(|current| current.text != request.text)
        {
            let old = self.current.take();
            self.kept = self
                .kept
                .take()
                .filter(|kept| kept.check.is_running())
                .or_else(|| old.and_then(KeptCheck::new))
                .filter(|kept| {
                    kept.check.is_running() && kept.is_useful(request.text, &self.config)
                });
            self.current = Some(CurrentText {
                text: request.text.to_owned(),
                sentences: OnceCell::new(),
                since: Instant::now(),
                prepared: false,
                check: None,
                latest: None,
            });
        }
        self.reads.send_replace(());
        let current = self.current.as_mut().expect("current text was just set");

        let settled = current.since.elapsed();
        if current.check.is_none() && settled >= CHECK_DEBOUNCE.max(request.local_debounce) {
            current.prepared = true;
        }
        current.receive();
        if let Some(latest) = &current.latest
            && latest.unfinished.is_some()
            && settled >= UNFINISHED_DEBOUNCE.max(request.local_debounce)
            && self
                .last_unfinished
                .is_none_or(|start| start.elapsed() >= UNFINISHED_INTERVAL)
        {
            current.prepared = true;
        }

        let Some(checked) = &current.latest else {
            return Vec::new();
        };
        let mut lints = checked.lints.clone();
        ignored.remove_ignored(&mut lints, &checked.document);
        lints
    }

    /// Starts the prepared check. Call it right after confirming that checking is still allowed.
    ///
    /// `permission` is confirmed before each request. When it is not given, the rest waits for a new
    /// check.
    pub fn send(&mut self, permission: impl SendPermission) {
        let permission: Arc<dyn SendPermission> = Arc::new(permission);
        let Some(current) = &mut self.current else {
            return;
        };
        if !std::mem::take(&mut current.prepared) {
            if current.has_more_to_check() {
                self.rewrites.unprepare();
            } else {
                self.rewrites.send(&self.runtime, permission);
            }
            return;
        }
        self.rewrites.give_way();
        if let Some(checker) = &self.checker {
            let unfinished = current
                .latest
                .as_mut()
                .and_then(|checked| checked.unfinished.take());
            if unfinished.is_some() {
                self.last_unfinished = Some(Instant::now());
            }
            current.check = Some(start_check(
                &self.runtime,
                checker.clone(),
                self.config.user_words.clone(),
                current.text.clone(),
                unfinished.is_some(),
                self.failed_texts.clone(),
                permission,
                self.reads.subscribe(),
            ));
        }
    }

    /// Keeps a prepared check from being sent until the text is read again.
    pub fn unprepare(&mut self) {
        if let Some(current) = &mut self.current {
            current.prepared = false;
        }
        self.rewrites.unprepare();
    }

    /// What the AI check knows about `text`, for "Fix all". A failed request leaves its sentences
    /// without AI fixes, so that they are not waited for. A result that [`Self::lints`] has not
    /// returned yet is not on the screen, so its sentences count as not checked. Without a key that
    /// works there is nothing to wait for.
    pub fn fix_state(&self, text: &str) -> LlmState {
        let Some(current) = self.current.as_ref().filter(|current| current.text == text) else {
            return LlmState::Unavailable;
        };
        let checked_sentences = current.sentences(&self.config);
        let key_failed = self
            .services
            .as_ref()
            .is_some_and(|services| services.all_keys_failed());
        let sentences = checked_sentences
            .iter()
            .map(|sentence| LlmSentence {
                checked: key_failed
                    || current
                        .latest
                        .as_ref()
                        .is_some_and(|checked| !checked.pending.contains(&sentence.text)),
                span: sentence.span,
                text: sentence.text.clone(),
            })
            .collect();
        LlmState::Available { sentences }
    }

    /// The AI lint that makes the same change to `text` as one of the suggestions of the local
    /// `lint`. Only the local one is marked (see [`merge_llm_lints`]), so this gives the AI reason.
    pub fn matching_lint(&self, text: &str, lint: &Lint) -> Option<Lint> {
        let current = self.current.as_ref()?;
        if current.text != text {
            return None;
        }
        let results = |lint: &Lint| -> Vec<Vec<char>> {
            lint.suggestions
                .iter()
                .map(|suggestion| {
                    let mut result = text.chars().collect();
                    suggestion.apply(lint.span, &mut result);
                    result
                })
                .collect()
        };
        let local = results(lint);
        current
            .latest
            .as_ref()?
            .lints
            .iter()
            .filter(|ai| ai.span.overlaps_with(lint.span))
            .find(|ai| results(ai).iter().any(|result| local.contains(result)))
            .cloned()
    }

    /// Who gave the `ai` lint of `text`. `None` with only one service.
    pub fn source_of(&self, text: &str, ai: &Lint) -> Option<AiSource> {
        let current = self
            .current
            .as_ref()
            .filter(|current| current.text == text)?;
        let mut sentences = current.latest.as_ref()?.services.iter();
        let (_, service) =
            sentences.find(|(span, _)| span.start <= ai.span.start && ai.span.start < span.end)?;
        self.services.as_ref()?.source(*service)
    }

    /// What is known about the `services`, to report to the main process. Nothing is while the
    /// worker has not seen these settings, because an old failure can be repaired by now.
    pub fn service_states(
        &self,
        services: &[AiServiceEntry],
        key_changes: u64,
    ) -> Vec<AiServiceState> {
        let is_current = |inputs: &CheckerInputs| inputs.services == services;
        match &self.services {
            Some(known)
                if self.inputs.as_ref().is_some_and(is_current)
                    && self.key_changes == key_changes =>
            {
                known.states()
            }
            _ => Vec::new(),
        }
    }

    /// What to show about the other versions of the sentence at `cursor`, a character offset in the
    /// `text` that [`Self::lints`] just got. Prepares their request once the corrections are known.
    ///
    /// Call it only while the versions can be seen: otherwise nothing may be sent for them, and
    /// [`Self::cancel_rewrite`] stops what is on its way.
    pub fn rewrite(&mut self, text: &str, cursor: usize) -> Option<RewriteView> {
        let Some((current, at)) = self.cursor_sentence(text, cursor) else {
            self.rewrites.cancel();
            return None;
        };
        let corrections = current.corrections(&at);
        let state = self.rewrites.state(&at.text, corrections)?;
        Some(RewriteView {
            span: at.span,
            sentence: at.text,
            state,
        })
    }

    /// Whether [`Self::rewrite`] has a sentence at `cursor`. Prepares and sends nothing.
    pub fn has_rewrite(&self, text: &str, cursor: usize) -> bool {
        self.cursor_sentence(text, cursor).is_some()
    }

    fn cursor_sentence(&self, text: &str, cursor: usize) -> Option<(&CurrentText, CursorSentence)> {
        self.services
            .as_ref()
            .filter(|services| !services.all_keys_failed())?;
        let current = self
            .current
            .as_ref()
            .filter(|current| current.text == text)?;
        let sentences = current.sentences(&self.config);
        let at = sentence_at_cursor(text, sentences, &self.config, cursor)?;
        Some((current, at))
    }

    pub fn cancel_rewrite(&mut self) {
        self.rewrites.cancel();
    }

    /// Sends the failed sentence at the cursor once more.
    pub fn retry_rewrite(&mut self) {
        self.rewrites.retry();
    }

    /// Remembers a version that the user put into the text, so that it is not sent.
    pub fn rewrite_applied(&mut self, version: &str) {
        self.rewrites.mark_applied(version.trim().to_owned());
        // It can have more than one sentence.
        let document = Document::new_markdown_default_curated(version);
        let config = LlmConfig {
            complete_sentences_only: false,
            min_words: 0,
            ..self.config.clone()
        };
        for sentence in sentences(&document, &config) {
            self.rewrites.mark_applied(sentence.text);
        }
    }

    /// Whether the check of `text` stopped with an error.
    pub fn failed(&self, text: &str) -> bool {
        self.current
            .as_ref()
            .filter(|current| current.text == text)
            .and_then(|current| current.latest.as_ref())
            .is_some_and(|checked| checked.failed)
    }

    /// `lint` with only the suggestion that the AI check makes too, and the AI reason for it.
    pub fn agreed_fix(&self, text: &str, lint: &Lint) -> Option<Lint> {
        if lint.suggestions.len() < 2 {
            return None;
        }
        lint.suggestions.iter().find_map(|suggestion| {
            let mut lint = lint.clone();
            lint.suggestions = vec![suggestion.clone()];
            lint.message = self.matching_lint(text, &lint)?.message;
            Some(lint)
        })
    }

    /// Aborts any request and discards its results. Cached sentences are kept.
    pub fn cancel(&mut self) {
        self.current = None;
        self.kept = None;
        self.rewrites.cancel();
    }

    fn refresh_checker(&mut self, request: &LlmCheckRequest<'_>) {
        let unchanged = self.inputs.as_ref().is_some_and(|inputs| {
            inputs.services == request.services
                && inputs.dialect == request.dialect
                && inputs.dictionary == *request.dictionary
        });
        let keys_changed =
            std::mem::replace(&mut self.key_changes, request.key_changes) != request.key_changes;
        // Also before the services are replaced, because the new ones read the same keys.
        if keys_changed && let Some(services) = &self.services {
            services.key_changed();
            lock(&self.failed_texts).clear();
        }
        if unchanged {
            return;
        }
        let only_dictionary_changed = self.inputs.as_ref().is_some_and(|inputs| {
            inputs.services == request.services && inputs.dialect == request.dialect
        });
        self.cancel();
        lock(&self.failed_texts).clear();
        self.inputs = Some(CheckerInputs {
            services: request.services.to_vec(),
            dialect: request.dialect,
            dictionary: request.dictionary.clone(),
        });
        self.config = checker_config(request);
        if only_dictionary_changed {
            self.rewrites.set_user_words(self.config.user_words.clone());
            return;
        }
        self.services = AiServices::new(request.services, &self.make_transport);
        self.checker = self.services.as_ref().map(|services| {
            Arc::new(Mutex::new(LlmChecker::new(
                services.transport(),
                self.config.clone(),
                request.dialect,
            )))
        });
        self.rewrites
            .replace_rewriter(self.services.clone(), self.config.clone(), request.dialect);
    }
}

fn checker_config(request: &LlmCheckRequest<'_>) -> LlmConfig {
    let user_words: BTreeSet<String> = request
        .dictionary
        .words_iter()
        .map(|word| word.iter().flat_map(|c| c.to_lowercase()).collect())
        .collect();
    LlmConfig {
        user_words: Arc::new(user_words),
        ..LlmConfig::default()
    }
}

fn start_check<T: ServiceTransport>(
    runtime: &Runtime,
    checker: Arc<Mutex<LlmChecker<GatedTransport<T>>>>,
    user_words: Arc<BTreeSet<String>>,
    text: String,
    with_unfinished: bool,
    failed_texts: FailedTexts,
    permission: Arc<dyn SendPermission>,
    reads: watch::Receiver<()>,
) -> Check {
    let (sender, results) = mpsc::channel();
    let replaced = Arc::new(AtomicBool::new(false));
    let permission: Arc<dyn SendPermission> = Arc::new(UntilReplaced {
        permission,
        reads,
        replaced: replaced.clone(),
    });
    let task = runtime.spawn(async move {
        // The popup hashes ignored lints with this same kind of document.
        let document = Document::new_markdown_default_curated(&text);
        let mut checker = checker.lock().await;
        checker.set_user_words(&user_words);
        let mut lookup = checker.lookup(&document);
        if with_unfinished {
            lookup.missing.extend(lookup.unfinished.take());
        }
        let failed_before = lock(&failed_texts).contains(&text);
        let request = !lookup.missing.is_empty() && !failed_before;
        let unanswered_before = unanswered(&lookup, failed_before);
        let _ = sender.send(Checked {
            document: document.clone(),
            pending: if failed_before {
                Vec::new()
            } else {
                without_answer(&lookup)
            },
            lints: lookup.lints,
            services: lookup.services,
            interrupted: false,
            unanswered: unanswered_before,
            asked: Vec::new(),
            failed: failed_before && (!lookup.missing.is_empty() || lookup.unfinished.is_some()),
            unfinished: lookup.unfinished.filter(|_| !request && !failed_before),
        });
        if !request {
            return;
        }

        checker.transport_mut().permission = Some(permission.clone());
        // Sentences answered before a failure are cached, so look them up either way.
        let show_answers = |checker: &mut LlmChecker<_>, next: &[String]| {
            let lookup = checker.lookup(&document);
            let _ = sender.send(Checked {
                document: document.clone(),
                pending: without_answer(&lookup),
                lints: lookup.lints,
                services: lookup.services,
                interrupted: false,
                failed: false,
                unfinished: None,
                unanswered: Vec::new(),
                asked: next.to_vec(),
            });
        };
        let requests = check_missing(&mut checker, &document, lookup.missing, show_answers);
        let result = while_permitted(&*permission, requests)
            .await
            .unwrap_or(Err(Stop::Interrupted));
        let interrupted = result == Err(Stop::Interrupted);
        let failed = result == Err(Stop::Failed);
        let succeeded = result.is_ok();
        if succeeded {
            lock(&failed_texts).clear();
        } else if failed {
            let mut failed_texts = lock(&failed_texts);
            if failed_texts.len() >= MAX_FAILED_TEXTS {
                failed_texts.pop_first();
            }
            failed_texts.insert(text);
        }
        let lookup = checker.lookup(&document);
        let unanswered = unanswered(&lookup, failed);
        let _ = sender.send(Checked {
            document,
            pending: if interrupted {
                without_answer(&lookup)
            } else {
                lookup
                    .unfinished
                    .iter()
                    .filter(|_| succeeded)
                    .cloned()
                    .collect()
            },
            lints: lookup.lints,
            services: lookup.services,
            interrupted,
            unanswered,
            asked: Vec::new(),
            failed,
            unfinished: lookup.unfinished.filter(|_| succeeded),
        });
    });
    Check {
        task,
        results,
        with_unfinished,
        replaced,
    }
}

pub fn without_answer(lookup: &Lookup) -> Vec<String> {
    let sentences = lookup.missing.iter().chain(&lookup.unfinished);
    sentences.cloned().collect()
}

fn unanswered(lookup: &Lookup, failed: bool) -> Vec<String> {
    if failed {
        without_answer(lookup)
    } else {
        Vec::new()
    }
}

/// Runs `requests` until the permission ends, which gives `None`.
pub async fn while_permitted<R>(
    permission: &dyn SendPermission,
    requests: impl Future<Output = R>,
) -> Option<R> {
    let mut requests = pin!(requests);
    // A request starts only while this is polled.
    poll_fn(|context| {
        if permission.still_given() {
            requests.as_mut().poll(context).map(Some)
        } else {
            Poll::Ready(None)
        }
    })
    .await
}

pub fn lock<T>(mutex: &StdMutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct AiTransport(pub AiClient);

impl LlmTransport for AiTransport {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        Ok(self.0.complete(system, user).await?)
    }
}

/// Builds a client for a service. Its key is read in the background for each request. Without a
/// key, only a service on this computer gets requests.
pub fn transport_to(entry: &AiServiceEntry, keys: Arc<dyn KeyStore>) -> Option<AiTransport> {
    let mut client = AiClient::new(entry.service()?, entry.model.clone(), keys)
        .key_optional()
        .with_level(entry.level.clone());
    if entry.is_local() {
        client = client.ask_for_json();
    }
    Some(AiTransport(client))
}

pub fn platform_transport() -> impl Fn(&AiServiceEntry) -> Option<AiTransport> {
    let keys = platform_key_store();
    move |entry| transport_to(entry, keys.clone()?)
}

/// Harper stores AI keys only in the macOS keychain, so other platforms have no AI check.
pub fn platform_key_store() -> Option<Arc<dyn KeyStore>> {
    #[cfg(target_os = "macos")]
    return Some(Arc::new(harper_ai_client::PausingKeyStore::new(
        harper_ai_client::Keychain,
        Duration::from_secs(600),
    )));
    #[cfg(not(target_os = "macos"))]
    None
}

/// Adds the AI lints that do not overlap one of Harper's own lints.
pub fn merge_llm_lints(organized: &mut BTreeMap<String, Vec<Lint>>, mut llm_lints: Vec<Lint>) {
    llm_lints.retain(|llm_lint| {
        !organized
            .values()
            .flatten()
            .any(|lint| lint.span.overlaps_with(llm_lint.span))
    });
    if !llm_lints.is_empty() {
        organized.insert(LLM_ORIGIN_TAG.to_owned(), llm_lints);
    }
}

#[cfg(test)]
#[path = "llm_worker_tests.rs"]
pub mod tests;
