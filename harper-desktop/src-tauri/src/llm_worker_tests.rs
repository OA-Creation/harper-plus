use super::*;
use crate::config::Config;
use harper_ai_client::{Error, Failure, Provider};
use harper_core::{
    DictWordMetadata, Span,
    linting::{LintKind, Suggestion},
};
use std::{
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::sleep,
};

pub const YESTERDAY: &str = "Yesterday we go to the office.";
const TODAY: &str = "Today they goes to the office.";

/// Fixes the two sentences above, and records every request.
#[derive(Clone, Default)]
pub struct FakeTransport {
    prompts: Arc<Mutex<Vec<(String, String)>>>,
    finished: Arc<AtomicUsize>,
    pub aborted: Arc<AtomicUsize>,
    delay: Duration,
    pub fails: Arc<AtomicBool>,
    pub no_key: Arc<AtomicBool>,
    /// Requests for other versions of a sentence, and whether only they fail.
    pub rewrites: Arc<Mutex<Vec<String>>>,
    pub rewrites_fail: Arc<AtomicBool>,
    pub rewrites_wait: Arc<AtomicBool>,
    /// One request at a time, as in the real client.
    bucket: Arc<tokio::sync::Mutex<()>>,
    /// Whether a usage limit makes the client refuse every request for now.
    pub paused: Arc<AtomicBool>,
}

struct AbortCounter(Option<Arc<AtomicUsize>>);

impl Drop for AbortCounter {
    fn drop(&mut self) {
        if let Some(aborted) = &self.0 {
            aborted.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl LlmTransport for FakeTransport {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        if self.no_key.load(Ordering::SeqCst) {
            return Err(harper_ai_client::Error {
                provider: Provider::Anthropic,
                kind: Failure::Credentials,
            }
            .into());
        }
        let _turn = self.bucket.lock().await;
        if self.paused.load(Ordering::SeqCst) {
            return Err(harper_ai_client::Error {
                provider: Provider::Anthropic,
                kind: Failure::Paused,
            }
            .into());
        }
        if system.contains("casual") {
            return self.rewrite(user).await;
        }
        self.prompts
            .lock()
            .unwrap()
            .push((system.to_owned(), user.to_owned()));
        let mut counter = AbortCounter(Some(self.aborted.clone()));
        tokio::time::sleep(self.delay).await;
        counter.0 = None;
        self.finished.fetch_add(1, Ordering::SeqCst);
        anyhow::ensure!(!self.fails.load(Ordering::SeqCst), "simulated failure");
        let answer = if user.contains(TODAY) {
            r#"{"fixes":[{"id":1,"text":"Today they go to the office.","changes":[{"old":"goes","new":"go","why":"The subject is plural."}]}]}"#
        } else {
            r#"{"fixes":[{"id":1,"text":"Yesterday we went to the office.","changes":[{"old":"go","new":"went","why":"Yesterday requires past tense."}]}]}"#
        };
        // Unfinished sentences stay unfinished.
        Ok(if user.contains("office</s>") {
            answer.replacen("office.", "office", 1)
        } else {
            answer.to_owned()
        })
    }
}

impl ServiceTransport for FakeTransport {
    async fn runs_elsewhere(&self) -> Result<bool, Error> {
        Ok(false)
    }

    async fn load(&self) -> Result<(), Error> {
        Ok(())
    }

    fn limited_for(&self) -> Option<Duration> {
        None
    }

    async fn asks_for_json(&self) -> bool {
        false
    }

    async fn complete_without_json(&self, _: &str, _: &str) -> anyhow::Result<String> {
        unreachable!()
    }

    fn key_changed(&self) {}
}

impl FakeTransport {
    async fn rewrite(&self, user: &str) -> anyhow::Result<String> {
        let sentence = user.trim_start_matches("<s id=\"1\">");
        let sentence = sentence.split("</s>").next().unwrap();
        self.rewrites.lock().unwrap().push(sentence.to_owned());
        let mut counter = AbortCounter(Some(self.aborted.clone()));
        while self.rewrites_wait.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        counter.0 = None;
        anyhow::ensure!(
            !self.rewrites_fail.load(Ordering::SeqCst),
            "simulated failure"
        );
        Ok(format!(
            r#"{{"formal":{{"text":"Formally, {sentence}"}},"casual":{{"text":"Well, {sentence}"}}}}"#
        ))
    }

    fn slow() -> Self {
        Self {
            delay: Duration::from_secs(60),
            ..Self::default()
        }
    }

    pub fn worker(&self) -> LlmWorker<Self> {
        let transport = self.clone();
        LlmWorker::new(move |_| Some(transport.clone()))
    }

    pub fn requests(&self) -> usize {
        self.prompts.lock().unwrap().len()
    }
}

pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(60), "timeout: {what}");
        sleep(Duration::from_millis(2));
    }
}

fn poll_with(
    worker: &mut LlmWorker<FakeTransport>,
    text: &str,
    dialect: Dialect,
    dictionary: &MutableDictionary,
    ignored: &IgnoredLints,
) -> Vec<Lint> {
    let lints = read_with(worker, text, dialect, dictionary, ignored);
    worker.send(|| true);
    lints
}

/// Reads the text without starting its check.
fn read_with(
    worker: &mut LlmWorker<FakeTransport>,
    text: &str,
    dialect: Dialect,
    dictionary: &MutableDictionary,
    ignored: &IgnoredLints,
) -> Vec<Lint> {
    worker.lints(
        LlmCheckRequest {
            text,
            local_debounce: Duration::ZERO,
            services: &Config::new().ai_services_in_use(),
            key_changes: 0,
            dialect,
            dictionary,
        },
        ignored,
    )
}

pub fn poll(worker: &mut LlmWorker<FakeTransport>, text: &str) -> Vec<Lint> {
    poll_with(
        worker,
        text,
        Dialect::American,
        &MutableDictionary::new(),
        &IgnoredLints::new(),
    )
}

/// Polls `text` as if it had already stopped changing.
fn poll_settled(worker: &mut LlmWorker<FakeTransport>, text: &str) -> Vec<Lint> {
    poll(worker, text);
    if let Some(current) = &mut worker.current {
        current.since -= CHECK_DEBOUNCE;
    }
    poll(worker, text)
}

/// Waits until the check of the current text has ended, and returns its lints.
pub fn finish(worker: &mut LlmWorker<FakeTransport>, text: &str) -> Vec<Lint> {
    poll_settled(worker, text);
    wait_until("the check ends", || {
        let current = worker.current.as_ref().unwrap();
        current.check.as_ref().unwrap().task.is_finished()
    });
    poll(worker, text)
}

#[test]
fn returns_the_fix_and_its_reason() {
    let transport = FakeTransport::default();
    let lints = finish(&mut transport.worker(), YESTERDAY);

    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].span, Span::new(13, 15));
    assert_eq!(lints[0].message, "Yesterday requires past tense.");
    assert_eq!(transport.requests(), 1);
}

#[test]
fn waits_until_the_text_stops_changing() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    poll(&mut worker, YESTERDAY);
    poll(&mut worker, YESTERDAY);
    assert!(worker.current.as_ref().unwrap().check.is_none());

    poll_settled(&mut worker, YESTERDAY);
    assert!(worker.current.as_ref().unwrap().check.is_some());
}

#[test]
fn turning_ai_off_aborts_the_request_and_sends_nothing_more() {
    let transport = FakeTransport::slow();
    let mut worker = transport.worker();
    poll_settled(&mut worker, YESTERDAY);
    wait_until("the request starts", || transport.requests() == 1);

    let lints = worker.lints(
        LlmCheckRequest {
            text: YESTERDAY,
            local_debounce: Duration::ZERO,
            services: &[],
            key_changes: 0,
            dialect: Dialect::American,
            dictionary: &MutableDictionary::new(),
        },
        &IgnoredLints::new(),
    );

    assert!(lints.is_empty());
    assert!(worker.current.is_none());
    wait_until("the request is aborted", || {
        transport.aborted.load(Ordering::SeqCst) == 1
    });
}

#[test]
fn long_texts_are_not_sent() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    poll_settled(
        &mut worker,
        &YESTERDAY.repeat(MAX_TEXT_BYTES / YESTERDAY.len() + 1),
    );
    assert!(worker.current.is_none());
}

#[test]
fn a_success_makes_failed_texts_eligible_again() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    transport.fails.store(true, Ordering::SeqCst);
    finish(&mut worker, YESTERDAY);

    transport.fails.store(false, Ordering::SeqCst);
    finish(&mut worker, TODAY);
    assert_eq!(finish(&mut worker, YESTERDAY).len(), 1);
}

#[test]
fn text_is_checked_after_a_missing_key_is_added() {
    let transport = FakeTransport {
        no_key: Arc::new(AtomicBool::new(true)),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    assert!(finish(&mut worker, YESTERDAY).is_empty());
    assert!(!worker.failed(YESTERDAY));
    // Nothing waits for an answer that cannot come, also not in another text.
    assert!(poll(&mut worker, UNFINISHED).is_empty());
    assert_eq!(unchecked(&worker, UNFINISHED), 0);
    // An outage does not mean that the key works now.
    transport.no_key.store(false, Ordering::SeqCst);
    transport.fails.store(true, Ordering::SeqCst);
    finish(&mut worker, TODAY);
    poll(&mut worker, UNFINISHED);
    assert_eq!(unchecked(&worker, UNFINISHED), 0);
    transport.fails.store(false, Ordering::SeqCst);

    // Opening the settings and returning to the editor cancels the current check.
    worker.cancel();
    assert_eq!(finish(&mut worker, YESTERDAY).len(), 1);
    poll(&mut worker, UNFINISHED);
    assert_eq!(unchecked(&worker, UNFINISHED), 1);
}

#[test]
fn failed_texts_are_not_sent_again_when_switching_editors() {
    let transport = FakeTransport {
        fails: Arc::new(AtomicBool::new(true)),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    for _ in 0..5 {
        assert!(finish(&mut worker, YESTERDAY).is_empty());
        worker.cancel();
        assert!(finish(&mut worker, TODAY).is_empty());
    }
    assert_eq!(transport.requests(), 2);
}

#[test]
fn the_request_uses_the_dialect_and_the_user_dictionary() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let mut dictionary = MutableDictionary::new();
    dictionary.append_word_str("Jira", DictWordMetadata::default());
    let text = "Jira is a helpful project.";
    let ignored = IgnoredLints::new();
    poll_with(&mut worker, text, Dialect::British, &dictionary, &ignored);
    worker.current.as_mut().unwrap().since -= CHECK_DEBOUNCE;
    poll_with(&mut worker, text, Dialect::British, &dictionary, &ignored);
    wait_until("the request starts", || transport.requests() == 1);

    let (system, user) = transport.prompts.lock().unwrap()[0].clone();
    assert!(system.contains("British English"));
    assert!(user.contains("These words are correct; keep them unchanged: Jira."));
}

fn finish_with(
    worker: &mut LlmWorker<FakeTransport>,
    text: &str,
    dictionary: &MutableDictionary,
) -> Vec<Lint> {
    let ignored = IgnoredLints::new();
    poll_with(worker, text, Dialect::American, dictionary, &ignored);
    worker.current.as_mut().unwrap().since -= CHECK_DEBOUNCE;
    poll_with(worker, text, Dialect::American, dictionary, &ignored);
    wait_until("the check ends", || {
        let current = worker.current.as_ref().unwrap();
        current.check.as_ref().unwrap().task.is_finished()
    });
    poll_with(worker, text, Dialect::American, dictionary, &ignored)
}

fn dictionary_of(words: &[&str]) -> MutableDictionary {
    let mut dictionary = MutableDictionary::new();
    for word in words {
        dictionary.append_word_str(word, DictWordMetadata::default());
    }
    dictionary
}

#[test]
fn a_change_of_the_dictionary_sends_only_sentences_with_the_word_again() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let mut lints = |words| finish_with(&mut worker, YESTERDAY, &dictionary_of(words)).len();
    assert_eq!(lints(&[]), 1);
    assert_eq!(lints(&["Jira"]), 1);
    assert_eq!(transport.requests(), 1);

    // The answer changes "go", which is right from now on.
    assert_eq!(lints(&["Jira", "go"]), 0);
    assert_eq!(transport.requests(), 2);
    let note = "keep them unchanged: go.";
    assert!(transport.prompts.lock().unwrap()[1].1.contains(note));

    assert_eq!(lints(&["Jira"]), 1);
    assert_eq!(transport.requests(), 3);
    assert!(!transport.prompts.lock().unwrap()[2].1.contains(note));
}

#[test]
fn an_answer_from_before_a_new_word_is_not_shown() {
    let transport = FakeTransport {
        delay: Duration::from_millis(200),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    poll_settled(&mut worker, YESTERDAY);
    wait_until("the request starts", || transport.requests() == 1);

    let lints = finish_with(&mut worker, YESTERDAY, &dictionary_of(&["office"]));
    assert_eq!(lints.len(), 1);
    assert_eq!(transport.requests(), 2);
    assert_eq!(transport.aborted.load(Ordering::SeqCst), 1);
}

#[test]
fn new_text_aborts_the_old_request_and_never_shows_its_results() {
    let transport = FakeTransport {
        delay: Duration::from_millis(200),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    poll_settled(&mut worker, YESTERDAY);
    wait_until("the request starts", || transport.requests() == 1);

    let lints = finish(&mut worker, TODAY);
    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].message, "The subject is plural.");
    assert_eq!(transport.aborted.load(Ordering::SeqCst), 1);
    assert_eq!(transport.finished.load(Ordering::SeqCst), 1);
}

#[test]
fn cancel_aborts_the_request() {
    let transport = FakeTransport::slow();
    let mut worker = transport.worker();
    poll_settled(&mut worker, YESTERDAY);
    wait_until("the request starts", || transport.requests() == 1);

    worker.cancel();
    wait_until("the request is aborted", || {
        transport.aborted.load(Ordering::SeqCst) == 1
    });
}

#[test]
fn alternating_editors_both_get_lints_with_one_request_each() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    for _ in 0..3 {
        assert_eq!(finish(&mut worker, YESTERDAY)[0].span, Span::new(13, 15));
        assert_eq!(finish(&mut worker, TODAY)[0].span, Span::new(11, 15));
        worker.cancel();
    }
    assert_eq!(transport.requests(), 2);
}

#[test]
fn only_new_sentences_are_sent() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    let lints = finish(&mut worker, &format!("{YESTERDAY} {TODAY}"));

    assert_eq!(lints.len(), 2);
    let prompts = transport.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[1].1.contains(YESTERDAY));
}

#[test]
fn ignored_lints_are_hidden() {
    let mut worker = FakeTransport::default().worker();
    let lints = finish(&mut worker, YESTERDAY);
    let mut ignored = IgnoredLints::new();
    // The same document as the popup builds when the user ignores a lint.
    ignored.ignore_lint(
        &lints[0],
        &Document::new_markdown_default_curated(YESTERDAY),
    );

    let lints = poll_with(
        &mut worker,
        YESTERDAY,
        Dialect::American,
        &MutableDictionary::new(),
        &ignored,
    );
    assert!(lints.is_empty());
}

#[test]
fn merge_drops_ai_lints_that_overlap_local_lints() {
    let lint = |start, end| Lint {
        span: Span::new(start, end),
        lint_kind: LintKind::Grammar,
        ..Lint::default()
    };
    let mut organized = BTreeMap::from([("Local".to_owned(), vec![lint(5, 7)])]);
    merge_llm_lints(&mut organized, vec![lint(4, 6), lint(9, 11)]);

    assert_eq!(organized["Local"], [lint(5, 7)]);
    assert_eq!(organized[LLM_ORIGIN_TAG], [lint(9, 11)]);
}

#[test]
fn a_local_lint_finds_the_ai_lint_with_the_same_change() {
    let mut worker = FakeTransport::default().worker();
    let go = YESTERDAY.find("go").unwrap();
    let local = |start, end, suggestions: &[&str]| Lint {
        span: Span::new(start, end),
        suggestions: suggestions
            .iter()
            .map(|text| Suggestion::ReplaceWith(text.chars().collect()))
            .collect(),
        ..Lint::default()
    };
    let same = local(go, go + 2, &["gone", "went"]);

    poll(&mut worker, YESTERDAY);
    assert_eq!(worker.matching_lint(YESTERDAY, &same), None);
    finish(&mut worker, YESTERDAY);

    let ai = worker.matching_lint(YESTERDAY, &same).unwrap();
    let agreed = worker.agreed_fix(YESTERDAY, &same).unwrap();
    assert_eq!(agreed.suggestions, same.suggestions[1..]);
    assert_eq!(agreed.message, ai.message);
    assert_eq!(ai.message, "Yesterday requires past tense.");
    // The same change, marked together with the next word.
    let wider = local(go, go + 5, &["went to"]);
    assert_eq!(worker.matching_lint(YESTERDAY, &wider), Some(ai));
    let several = local(go, go + 2, &["goes", "gone"]);
    assert_eq!(worker.agreed_fix(YESTERDAY, &several), None);
    let different = local(go, go + 2, &["goes"]);
    assert_eq!(worker.matching_lint(YESTERDAY, &different), None);
    let elsewhere = local(0, 9, &["went"]);
    assert_eq!(worker.matching_lint(YESTERDAY, &elsewhere), None);
    assert_eq!(worker.matching_lint("Another text.", &same), None);
    worker.cancel();
    assert_eq!(worker.matching_lint(YESTERDAY, &same), None);
}

#[test]
fn fix_all_waits_for_a_running_check_but_not_for_a_failed_one() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = "We was late for the train.";
    let checked = |worker: &LlmWorker<FakeTransport>| match worker.fix_state(text) {
        LlmState::Available { sentences } => Some(sentences[0].checked),
        LlmState::Unavailable => None,
    };

    assert_eq!(checked(&worker), None);
    poll(&mut worker, text);
    assert_eq!(checked(&worker), Some(false));
    finish(&mut worker, text);
    assert_eq!(checked(&worker), Some(true));
    worker.cancel();
    assert_eq!(checked(&worker), None);
}

#[test]
fn fix_all_does_not_wait_for_a_failed_request() {
    let transport = FakeTransport::default();
    transport.fails.store(true, Ordering::SeqCst);
    let mut worker = transport.worker();
    let text = "We was late for the train.";

    poll(&mut worker, text);
    assert!(!worker.failed(text));
    finish(&mut worker, text);
    assert!(worker.failed(text));

    let LlmState::Available { sentences } = worker.fix_state(text) else {
        panic!("expected the AI state");
    };
    assert!(sentences[0].checked);
}

#[test]
fn fix_all_waits_until_a_new_result_is_shown() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let checked = |worker: &LlmWorker<FakeTransport>| match worker.fix_state(YESTERDAY) {
        LlmState::Available { sentences } => sentences[0].checked,
        LlmState::Unavailable => panic!("expected the AI state"),
    };

    poll_settled(&mut worker, YESTERDAY);
    wait_until("the check ends", || {
        let current = worker.current.as_ref().unwrap();
        current.check.as_ref().unwrap().task.is_finished()
    });
    assert!(!checked(&worker));

    assert_eq!(poll(&mut worker, YESTERDAY).len(), 1);
    assert!(checked(&worker));
}

/// Reads `text` after it stopped changing, which prepares its check.
fn prepare(worker: &mut LlmWorker<FakeTransport>, text: &str) {
    for _ in 0..2 {
        read_with(
            worker,
            text,
            Dialect::American,
            &MutableDictionary::new(),
            &IgnoredLints::new(),
        );
        worker.current.as_mut().unwrap().since -= CHECK_DEBOUNCE;
    }
    assert!(worker.current.as_ref().unwrap().prepared);
}

#[test]
fn reading_alone_never_sends() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    prepare(&mut worker, YESTERDAY);
    assert!(worker.current.as_ref().unwrap().check.is_none());

    worker.send(|| true);
    wait_until("the request is sent", || transport.requests() == 1);
}

#[test]
fn a_switch_or_new_settings_before_sending_stop_the_request() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    prepare(&mut worker, YESTERDAY);
    worker.cancel();
    worker.send(|| true);
    assert!(worker.current.is_none());

    prepare(&mut worker, YESTERDAY);
    worker.unprepare();
    worker.send(|| true);
    assert!(worker.current.as_ref().unwrap().check.is_none());

    prepare(&mut worker, YESTERDAY);
    worker.send(|| true);
    wait_until("the request is sent", || transport.requests() == 1);
}

#[test]
fn a_switch_during_a_check_stops_its_other_batches_until_a_new_check() {
    let transport = FakeTransport {
        delay: Duration::from_millis(50),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    let batch_size = LlmConfig::default().batch_size;
    let others = (0..batch_size * 2).map(|i| format!("They walk to house number {i} today."));
    let text = std::iter::once(YESTERDAY.to_owned())
        .chain(others)
        .collect::<Vec<_>>()
        .join(" ");
    prepare(&mut worker, &text);
    // Three batches, and the switch comes during the second one.
    let requests = transport.prompts.clone();
    worker.send(move || requests.lock().unwrap().len() < 2);
    wait_until("the check ends", || {
        let check = worker.current.as_ref().unwrap().check.as_ref();
        check.unwrap().task.is_finished()
    });
    assert_eq!(transport.requests(), 2);

    // It is not a failure, the first answer is kept, and the text waits before the new check.
    assert_eq!(poll(&mut worker, &text).len(), 1);
    assert!(lock(&worker.failed_texts).is_empty());
    assert!(worker.current.as_ref().unwrap().check.is_none());
    assert_eq!(transport.requests(), 2);

    // Only the two unanswered batches are sent.
    assert_eq!(finish(&mut worker, &text).len(), 1);
    let prompts = transport.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 4);
    assert!(
        !prompts[2..]
            .iter()
            .any(|(_, user)| user.contains(YESTERDAY))
    );
}

/// Answers the questions of a check in turn, and never answers when there are no more answers.
struct Answers(Mutex<Vec<bool>>);

impl SendPermission for Answers {
    fn still_given(&self) -> bool {
        true
    }

    fn confirm(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        let answer = self.0.lock().unwrap().pop();
        Box::pin(async move {
            match answer {
                Some(answer) => answer,
                None => std::future::pending().await,
            }
        })
    }
}

fn two_batches() -> String {
    let others = (0..LlmConfig::default().batch_size)
        .map(|i| format!("They walk to house number {i} today."));
    std::iter::once(YESTERDAY.to_owned())
        .chain(others)
        .collect::<Vec<_>>()
        .join(" ")
}

fn check_ended(worker: &LlmWorker<FakeTransport>) -> bool {
    let check = worker.current.as_ref().unwrap().check.as_ref();
    check.unwrap().task.is_finished()
}

#[test]
fn an_unconfirmed_request_is_not_sent_and_is_not_a_failure() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = two_batches();
    prepare(&mut worker, &text);
    worker.send(Answers(Mutex::new(vec![false, true])));
    wait_until("the check ends", || check_ended(&worker));
    assert_eq!(transport.requests(), 1);

    // The first answer is shown, and the rest waits anew before another check may ask.
    assert_eq!(poll(&mut worker, &text).len(), 1);
    assert!(lock(&worker.failed_texts).is_empty());
    assert!(worker.current.as_ref().unwrap().check.is_none());
    assert!(!worker.current.as_ref().unwrap().prepared);
    assert_eq!(transport.requests(), 1);

    // Once confirmed, only the other batch is sent.
    assert_eq!(finish(&mut worker, &text).len(), 1);
    assert_eq!(transport.requests(), 2);
}

#[test]
fn a_batch_is_shown_while_the_next_one_waits() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = format!("{} {UNFINISHED}", two_batches());
    prepare(&mut worker, &text);
    // The second question is never answered.
    worker.send(Answers(Mutex::new(vec![true])));
    wait_until("the first answer shows", || {
        poll(&mut worker, &text).len() == 1
    });
    assert!(!check_ended(&worker));
    assert!(!worker.failed(&text));
    assert_eq!(transport.requests(), 1);
    // The last finished sentence and the unfinished one still wait for their answers.
    assert_eq!(unchecked(&worker, &text), 2);
    let corrected = Corrections::Known("Yesterday we went to the office.".to_owned());
    assert_eq!(corrections(&worker, 3), corrected);
}

#[test]
fn repeated_refusals_send_nothing() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    for _ in 0..2 {
        prepare(&mut worker, YESTERDAY);
        worker.send(Answers(Mutex::new(vec![false])));
        wait_until("the check ends", || check_ended(&worker));
    }
    assert_eq!(transport.requests(), 0);
    assert!(lock(&worker.failed_texts).is_empty());
}

#[test]
fn cancelling_ends_the_wait_for_a_confirmation() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    prepare(&mut worker, YESTERDAY);
    worker.send(Answers(Mutex::new(Vec::new())));
    let checker = worker.checker.clone().unwrap();
    wait_until("the check starts", || checker.try_lock().is_err());
    worker.cancel();
    wait_until("the check lets go", || checker.try_lock().is_ok());
    assert_eq!(transport.requests(), 0);
}

const UNFINISHED: &str = "Yesterday we go to the office";

/// Reads `text` as if it had not changed for `pause`, lets its checks end, and returns the lints.
fn read_after(worker: &mut LlmWorker<FakeTransport>, text: &str, pause: Duration) -> Vec<Lint> {
    poll(worker, text);
    worker.current.as_mut().unwrap().since -= pause;
    // The check of the finished sentences, then the one of the unfinished sentence.
    for _ in 0..2 {
        poll(worker, text);
        wait_until("the check ends", || check_ended(worker));
    }
    poll(worker, text)
}

/// How many sentences "Fix all" says are still being checked.
fn unchecked(worker: &LlmWorker<FakeTransport>, text: &str) -> usize {
    match worker.fix_state(text) {
        LlmState::Available { sentences } => sentences
            .iter()
            .filter(|sentence| !sentence.checked)
            .count(),
        LlmState::Unavailable => panic!("expected the AI state"),
    }
}

#[test]
fn an_unfinished_sentence_is_checked_once_after_a_longer_pause() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    assert!(read_after(&mut worker, UNFINISHED, CHECK_DEBOUNCE).is_empty());
    assert_eq!(transport.requests(), 0);
    assert_eq!(unchecked(&worker, UNFINISHED), 1);

    worker.cancel();
    let lints = read_after(&mut worker, UNFINISHED, UNFINISHED_DEBOUNCE);
    assert_eq!(lints[0].span, Span::new(13, 15));
    assert_eq!(unchecked(&worker, UNFINISHED), 0);
    worker.cancel();
    assert_eq!(
        read_after(&mut worker, UNFINISHED, UNFINISHED_DEBOUNCE),
        lints
    );
    assert_eq!(transport.requests(), 1);
}

#[test]
fn finished_sentences_do_not_wait_for_an_unfinished_one() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = format!("{TODAY} {UNFINISHED}");
    assert_eq!(read_after(&mut worker, &text, CHECK_DEBOUNCE).len(), 1);
    assert_eq!(transport.requests(), 1);
    assert!(!transport.prompts.lock().unwrap()[0].1.contains(UNFINISHED));
    assert_eq!(unchecked(&worker, &text), 1);
}

#[test]
fn an_unfinished_sentence_counts_while_the_others_are_checked() {
    let mut worker = FakeTransport::slow().worker();
    // A list item without punctuation is never sent.
    let text = format!("- This item has no end\n\n{TODAY} {UNFINISHED}");
    poll_settled(&mut worker, &text);
    assert_eq!(unchecked(&worker, &text), 2);
    wait_until("the check starts", || {
        poll(&mut worker, &text);
        worker.current.as_ref().unwrap().latest.is_some()
    });
    assert_eq!(unchecked(&worker, &text), 2);
}

#[test]
fn unfinished_sentences_are_not_sent_at_every_pause() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let last = "They walks to the house";
    // Writing on, changing the start, and going back and forth between two editors.
    for text in [
        "Yesterday we go",
        "Yesterday we go to",
        "And yesterday we go to",
        last,
        "Yesterday we go to the",
        last,
    ] {
        read_after(&mut worker, text, UNFINISHED_DEBOUNCE);
        assert_eq!(transport.requests(), 1, "{text}");
    }

    *worker.last_unfinished.as_mut().unwrap() -= UNFINISHED_INTERVAL;
    poll(&mut worker, last);
    wait_until("the last text is sent", || transport.requests() == 2);
    assert!(transport.prompts.lock().unwrap()[1].1.contains(last));
}

#[test]
fn a_completed_sentence_is_checked_again_without_old_lints() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    assert_eq!(
        read_after(&mut worker, UNFINISHED, UNFINISHED_DEBOUNCE).len(),
        1
    );
    for text in ["Yesterday we go to the office a", YESTERDAY] {
        assert!(poll(&mut worker, text).is_empty());
    }
    assert_eq!(finish(&mut worker, YESTERDAY).len(), 1);
    assert_eq!(transport.requests(), 2);
}

#[test]
fn an_unfinished_sentence_needs_permission_and_is_not_resent_after_a_failure() {
    let transport = FakeTransport::default();
    transport.fails.store(true, Ordering::SeqCst);
    let mut worker = transport.worker();
    read_after(&mut worker, UNFINISHED, CHECK_DEBOUNCE);
    worker.current.as_mut().unwrap().since -= UNFINISHED_DEBOUNCE;
    let read = |worker: &mut _| {
        read_with(
            worker,
            UNFINISHED,
            Dialect::American,
            &MutableDictionary::new(),
            &IgnoredLints::new(),
        )
    };
    read(&mut worker);
    worker.unprepare();
    worker.send(|| true);
    read(&mut worker);
    worker.send(Answers(Mutex::new(vec![false])));
    wait_until("the check ends", || check_ended(&worker));
    assert_eq!(transport.requests(), 0);

    for requests in [1, 1] {
        worker.last_unfinished = None;
        read_after(&mut worker, UNFINISHED, UNFINISHED_DEBOUNCE);
        assert_eq!(transport.requests(), requests);
        assert!(worker.failed(UNFINISHED));
        worker.cancel();
    }
}

fn corrections(worker: &LlmWorker<FakeTransport>, cursor: usize) -> Corrections {
    let current = worker.current.as_ref().unwrap();
    let sentences = current.sentences(&worker.config);
    let at = harper_llm::sentence_at_cursor(&current.text, sentences, &worker.config, cursor);
    current.corrections(&at.unwrap())
}

#[test]
fn a_sentence_has_its_corrections_once_its_check_ends() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = format!("{YESTERDAY} We had lunch. {UNFINISHED}");
    poll(&mut worker, &text);
    assert_eq!(corrections(&worker, 3), Corrections::NotStarted);

    // The dictionary is loaded now, so the unfinished sentence still waits below.
    finish(&mut worker, TODAY);
    finish(&mut worker, &text);
    let unchanged = Corrections::Known("We had lunch.".to_owned());
    assert_eq!(corrections(&worker, 40), unchanged);
    let corrected = Corrections::Known("Yesterday we went to the office.".to_owned());
    assert_eq!(corrections(&worker, 3), corrected);
    assert_eq!(corrections(&worker, text.len()), Corrections::NotStarted);
}

#[test]
fn a_sentence_without_an_answer_is_not_taken_for_a_correct_one() {
    let mut worker = FakeTransport::slow().worker();
    let text = format!("{TODAY} {UNFINISHED}");
    poll_settled(&mut worker, &text);
    for _ in 0..2 {
        assert_eq!(corrections(&worker, 3), Corrections::Running);
        assert_eq!(corrections(&worker, text.len()), Corrections::NotStarted);
        wait_until("the check starts", || {
            poll(&mut worker, &text);
            worker.current.as_ref().unwrap().latest.is_some()
        });
    }
    let mut worker = FakeTransport::slow().worker();
    poll_settled(&mut worker, UNFINISHED);
    wait_until("the check of the unfinished sentence starts", || {
        worker.current.as_mut().unwrap().since -= UNFINISHED_DEBOUNCE;
        poll(&mut worker, UNFINISHED);
        worker.last_unfinished.is_some()
    });
    assert_eq!(corrections(&worker, 3), Corrections::Running);

    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    finish(&mut worker, TODAY);
    transport.fails.store(true, Ordering::SeqCst);
    let text = format!("{TODAY} {YESTERDAY}");
    // The second time, the text is known to fail and is not sent.
    for _ in 0..2 {
        finish(&mut worker, &text);
        let corrected = Corrections::Known("Today they go to the office.".to_owned());
        assert_eq!(corrections(&worker, 3), corrected);
        assert_eq!(corrections(&worker, 40), Corrections::Failed);
        worker.cancel();
    }
    assert_eq!(transport.requests(), 2);
}

#[test]
fn a_rewrite_waits_until_the_results_of_an_ended_check_are_read() {
    let transport = FakeTransport {
        delay: Duration::from_millis(500),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    let text = format!("{YESTERDAY} {TODAY} {UNFINISHED}");
    poll_settled(&mut worker, &text);
    wait_until("the check starts", || {
        poll(&mut worker, &text);
        worker.current.as_ref().unwrap().latest.is_some()
    });
    worker.rewrite(&text, 3);
    sleep(Duration::from_millis(650));
    assert!(worker.rewrite(&text, 3).is_some());
    wait_until("the check ends", || {
        !worker
            .current
            .as_ref()
            .unwrap()
            .check
            .as_ref()
            .unwrap()
            .is_running()
    });

    // The unfinished sentence is still to come, but the text was not read again yet.
    let permission = Arc::new(());
    let used = permission.clone();
    worker.send(move || Arc::strong_count(&used) > 0);
    assert_eq!(Arc::strong_count(&permission), 1);
    poll(&mut worker, &text);
    assert!(transport.rewrites.lock().unwrap().is_empty());
}

/// Lets a check of `text` send its first request, and reads what it asks.
fn start_request(worker: &mut LlmWorker<FakeTransport>, transport: &FakeTransport, text: &str) {
    poll_settled(worker, text);
    wait_until("the request starts", || transport.requests() == 1);
    poll(worker, text);
}

#[test]
fn typing_on_keeps_the_request_and_sends_its_sentences_only_once() {
    let transport = FakeTransport {
        delay: Duration::from_millis(200),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    start_request(&mut worker, &transport, YESTERDAY);
    let mut text = YESTERDAY.to_owned();
    for typed in [" ", "We", " like", " it."] {
        text += typed;
        assert!(poll(&mut worker, &text).is_empty());
    }
    // The new check waits for the kept one, and then asks only for the new sentence.
    assert_eq!(finish(&mut worker, &text).len(), 1);
    assert_eq!(transport.aborted.load(Ordering::SeqCst), 0);
    let prompts = transport.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[1].1.contains(YESTERDAY));
}

#[test]
fn a_replaced_text_sends_no_other_batch() {
    let transport = FakeTransport {
        delay: Duration::from_millis(100),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    start_request(&mut worker, &transport, &two_batches());
    // The sentence of the second batch is deleted.
    let text = two_batches();
    let text = &text[..text.rfind(" They").unwrap()];
    poll(&mut worker, text);
    wait_until("the kept check ends", || {
        !worker.kept.as_ref().unwrap().check.is_running()
    });
    assert_eq!(finish(&mut worker, text).len(), 1);
    assert_eq!(transport.requests(), 1);
    assert!(lock(&worker.failed_texts).is_empty());
}

#[test]
fn a_request_without_a_sentence_of_the_new_text_is_aborted() {
    for new_text in [
        "Yesterday we go to the offices.",
        // The sentence is longer now, although its old text is still there.
        "But Yesterday we go to the office.",
        "We had lunch Yesterday we go to the office.",
        "",
        TODAY,
    ] {
        let transport = FakeTransport::slow();
        let mut worker = transport.worker();
        start_request(&mut worker, &transport, YESTERDAY);
        // Also when it was kept before.
        poll(&mut worker, &format!("{YESTERDAY} We"));
        assert!(worker.kept.is_some());
        poll(&mut worker, new_text);
        wait_until("the request is aborted", || {
            transport.aborted.load(Ordering::SeqCst) == 1
        });
    }
}

#[test]
fn everything_that_stops_a_check_stops_a_kept_one() {
    let long = YESTERDAY.repeat(MAX_TEXT_BYTES / YESTERDAY.len() + 1);
    let next = format!("{YESTERDAY} We");
    let read = |worker: &mut LlmWorker<FakeTransport>, text: &str, enabled, dialect| {
        let mut config = Config::new();
        config.ai_settings.enabled = enabled;
        worker.lints(
            LlmCheckRequest {
                text,
                local_debounce: Duration::ZERO,
                services: &config.ai_services_in_use(),
                key_changes: 0,
                dialect,
                dictionary: &MutableDictionary::new(),
            },
            &IgnoredLints::new(),
        );
    };
    type Stop<'a> = &'a dyn Fn(&mut LlmWorker<FakeTransport>);
    let stops: [(&str, Stop); 4] = [
        // Another app or input source, or a hidden overlay.
        ("cancel", &|worker| worker.cancel()),
        ("AI off", &|worker| {
            read(worker, &next, false, Dialect::American)
        }),
        ("new settings", &|worker| {
            read(worker, &next, true, Dialect::British)
        }),
        ("long text", &|worker| {
            read(worker, &long, true, Dialect::American)
        }),
    ];
    for (what, stop) in stops {
        let transport = FakeTransport::slow();
        let mut worker = transport.worker();
        start_request(&mut worker, &transport, YESTERDAY);
        poll(&mut worker, &next);
        assert!(worker.kept.is_some());
        stop(&mut worker);
        assert!(worker.kept.is_none(), "{what}");
        wait_until(what, || transport.aborted.load(Ordering::SeqCst) == 1);
    }
}

#[test]
fn a_kept_check_ends_with_its_permission() {
    let transport = FakeTransport {
        delay: Duration::from_secs(1),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    let allowed = Arc::new(AtomicBool::new(true));
    prepare(&mut worker, YESTERDAY);
    let permission = allowed.clone();
    worker.send(move || permission.load(Ordering::SeqCst));
    wait_until("the request starts", || transport.requests() == 1);
    poll(&mut worker, YESTERDAY);
    poll(&mut worker, &format!("{YESTERDAY} We"));
    allowed.store(false, Ordering::SeqCst);
    wait_until("the kept check ends", || {
        !worker.kept.as_ref().unwrap().check.is_running()
    });
    assert_eq!(transport.finished.load(Ordering::SeqCst), 0);
    assert_eq!(transport.aborted.load(Ordering::SeqCst), 1);
}

/// Confirms once it is opened.
#[derive(Clone, Default)]
struct Gate {
    asked: Arc<AtomicBool>,
    open: Arc<AtomicBool>,
}

impl SendPermission for Gate {
    fn still_given(&self) -> bool {
        true
    }

    fn confirm(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        self.asked.store(true, Ordering::SeqCst);
        Box::pin(async {
            while !self.open.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            true
        })
    }
}

#[test]
fn a_text_replaced_before_its_request_is_confirmed_sends_nothing() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let gate = Gate::default();
    prepare(&mut worker, YESTERDAY);
    worker.send(gate.clone());
    wait_until("the question", || gate.asked.load(Ordering::SeqCst));
    poll(&mut worker, YESTERDAY);
    poll(&mut worker, &format!("{YESTERDAY} We"));
    gate.open.store(true, Ordering::SeqCst);
    wait_until("the kept check ends", || {
        !worker.kept.as_ref().unwrap().check.is_running()
    });
    assert_eq!(transport.requests(), 0);
    assert!(lock(&worker.failed_texts).is_empty());
}

#[test]
fn a_failure_of_a_kept_check_does_not_stop_the_new_text() {
    let transport = FakeTransport {
        delay: Duration::from_millis(100),
        ..FakeTransport::default()
    };
    transport.fails.store(true, Ordering::SeqCst);
    let mut worker = transport.worker();
    start_request(&mut worker, &transport, YESTERDAY);
    let text = format!("{YESTERDAY} We like it.");
    poll(&mut worker, &text);
    wait_until("the kept check fails", || {
        !worker.kept.as_ref().unwrap().check.is_running()
    });
    transport.fails.store(false, Ordering::SeqCst);
    assert_eq!(finish(&mut worker, &text).len(), 1);
    assert_eq!(transport.requests(), 2);
}

/// Lets a check of the unfinished last sentence of `text` send its request.
fn start_unfinished(worker: &mut LlmWorker<FakeTransport>, transport: &FakeTransport, text: &str) {
    poll(worker, text);
    wait_until("the request starts", || {
        worker.current.as_mut().unwrap().since -= UNFINISHED_DEBOUNCE;
        poll(worker, text);
        transport.requests() == 1
    });
}

#[test]
fn a_request_for_an_unfinished_sentence_is_aborted_when_it_changes() {
    for more in [" today", "."] {
        let transport = FakeTransport::slow();
        let mut worker = transport.worker();
        start_unfinished(&mut worker, &transport, UNFINISHED);
        poll(&mut worker, &format!("{UNFINISHED}{more}"));
        assert!(worker.kept.is_none());
        wait_until("the request is aborted", || {
            transport.aborted.load(Ordering::SeqCst) == 1
        });
    }
}

#[test]
fn a_request_for_an_unfinished_sentence_goes_on_while_it_stays_the_same() {
    // Another sentence changes, a space follows, or a new paragraph starts. One word is too short
    // for a check of its own.
    for (before, after) in [("Hi. ", " "), ("Hello. ", "\n\nThe")] {
        let transport = FakeTransport {
            delay: Duration::from_millis(200),
            ..FakeTransport::default()
        };
        let mut worker = transport.worker();
        start_unfinished(&mut worker, &transport, &format!("Hello. {UNFINISHED}"));
        let text = format!("{before}{UNFINISHED}{after}");
        poll(&mut worker, &text);
        assert!(worker.kept.is_some());
        assert_eq!(finish(&mut worker, &text).len(), 1);
        assert_eq!(transport.requests(), 1);
        assert_eq!(transport.aborted.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn a_rewrite_waits_for_a_kept_check() {
    let transport = FakeTransport {
        delay: Duration::from_millis(1500),
        ..FakeTransport::default()
    };
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    let text = format!("{YESTERDAY} {TODAY}");
    poll_settled(&mut worker, &text);
    wait_until("the second request starts", || transport.requests() == 2);
    poll(&mut worker, &text);

    // The sentence at the cursor has its answer, and the new text asks nothing that is not on its
    // way already.
    let text = format!("{text} ");
    poll_settled(&mut worker, &text);
    worker.rewrite(&text, 3);
    sleep(Duration::from_millis(650));
    assert!(worker.kept.as_ref().unwrap().check.is_running());
    poll(&mut worker, &text);
    worker.rewrite(&text, 3);
    let permission = Arc::new(());
    let used = permission.clone();
    worker.send(move || Arc::strong_count(&used) > 0);
    assert_eq!(Arc::strong_count(&permission), 1);
    assert_eq!(transport.finished.load(Ordering::SeqCst), 1);

    wait_until("the rewrite is sent", || {
        poll(&mut worker, &text);
        worker.rewrite(&text, 3);
        worker.send(|| true);
        !transport.rewrites.lock().unwrap().is_empty()
    });
    assert_eq!(transport.finished.load(Ordering::SeqCst), 2);
    assert_eq!(transport.requests(), 2);
    assert_eq!(transport.aborted.load(Ordering::SeqCst), 0);
}
