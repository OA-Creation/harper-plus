//! Decides when the sentence at the cursor is sent for its formal and casual versions.
//!
//! The corrections come first. Requests to one service and model wait for each other, so none starts
//! here while the AI check has something to send, and a new check stops the one that is running.
//! The services are the same as those of the check, and so are the rules for going to the next one.

use std::{
    collections::{BTreeSet, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use harper_core::{Dialect, Span};
use harper_llm::{LlmConfig, Rewrite, RewriteOutcome, Rewriter, rewrite::can_rewrite};
use tokio::{
    runtime::Runtime,
    sync::{Mutex, watch},
    task::JoinHandle,
};

use crate::ai_services::{AiServices, GatedTransport, ServiceTransport, Stop, rewrite_sentence};
use crate::llm_worker::{
    Corrections, FailedTexts, SendPermission, UntilReplaced, lock, while_permitted,
};

/// The cursor must stay in a sentence for this long, so that passing through a text sends nothing.
const CURSOR_DEBOUNCE: Duration = Duration::from_millis(600);

/// The two versions of the sentence at the cursor, or why there are none yet.
#[derive(Debug, Clone, PartialEq)]
pub struct RewriteView {
    /// Where `sentence` is in the text.
    pub span: Span<char>,
    pub sentence: String,
    pub state: RewriteState,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RewriteState {
    Waiting,
    /// Only the user can start another try.
    Failed,
    Natural,
    Ready {
        formal: Option<Rewrite>,
        casual: Option<Rewrite>,
    },
}

struct Target {
    sentence: String,
    since: Instant,
    /// The corrected sentence that `send` may send.
    prepared: Option<String>,
    request: Option<Request>,
    /// The last sentence that was shown as failed.
    failed: Option<String>,
    /// The user wants a try although the corrections failed.
    without_corrections: bool,
}

struct Request {
    sentence: String,
    task: JoinHandle<()>,
    /// Changes each time the strip still wants this sentence. See [`UntilReplaced`].
    reads: watch::Sender<()>,
    dropped: Arc<AtomicBool>,
}

impl Drop for Request {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
        self.task.abort();
    }
}

pub struct RewriteWorker<T: ServiceTransport> {
    services: Option<Arc<AiServices<T>>>,
    // Only the request locks this for longer, and at most one exists.
    rewriter: Option<Arc<Mutex<Rewriter<GatedTransport<T>>>>>,
    /// Given to the rewriter each time it is used, because a stopped request can still lock it.
    user_words: Arc<BTreeSet<String>>,
    target: Option<Target>,
    /// Sentences whose request failed. They are sent again only when the user asks.
    failed: FailedTexts,
    /// Versions that the user put into a text. They are never sent, also with other settings.
    applied: HashSet<String>,
}

impl<T: ServiceTransport> RewriteWorker<T> {
    pub fn new() -> Self {
        Self {
            services: None,
            rewriter: None,
            user_words: Arc::default(),
            target: None,
            failed: FailedTexts::default(),
            applied: HashSet::new(),
        }
    }

    /// Forgets all answers, because they depend on the settings.
    pub fn replace_rewriter(
        &mut self,
        services: Option<Arc<AiServices<T>>>,
        config: LlmConfig,
        dialect: Dialect,
    ) {
        self.cancel();
        // A stopped request can still write to the old one.
        self.failed = FailedTexts::default();
        self.user_words = config.user_words.clone();
        self.rewriter = services.as_ref().map(|services| {
            let rewriter = Rewriter::new(services.transport(), config, dialect);
            Arc::new(Mutex::new(rewriter))
        });
        self.services = services;
    }

    /// Forgets the answers that depend on a word that was added or removed.
    pub fn set_user_words(&mut self, words: Arc<BTreeSet<String>>) {
        self.cancel();
        self.failed = FailedTexts::default();
        self.user_words = words;
    }

    /// Aborts any request. Known answers are kept.
    pub fn cancel(&mut self) {
        self.target = None;
    }

    /// Makes way for the AI check. The sentence starts again after it.
    pub fn give_way(&mut self) {
        self.unprepare();
        if let Some(target) = &mut self.target {
            target.request = None;
        }
    }

    pub fn unprepare(&mut self) {
        if let Some(target) = &mut self.target {
            target.prepared = None;
        }
    }

    pub fn mark_applied(&mut self, sentence: String) {
        self.applied.insert(sentence);
    }

    /// Lets the failed sentence at the cursor be sent once more.
    pub fn retry(&mut self) {
        if let Some(target) = &mut self.target
            && let Some(sentence) = target.failed.take()
        {
            lock(&self.failed).remove(&sentence);
            target.request = None;
            target.without_corrections = true;
            if let Some(services) = &self.services {
                services.retry_now();
            }
        }
    }

    /// What to show for `sentence`. Prepares its request when it is time.
    /// `None` when there is nothing to show.
    pub fn state(&mut self, sentence: &str, corrections: Corrections) -> Option<RewriteState> {
        if self.applied.contains(sentence) {
            self.cancel();
            return None;
        }
        if self
            .target
            .as_ref()
            .is_none_or(|target| target.sentence != sentence)
        {
            self.target = Some(Target {
                sentence: sentence.to_owned(),
                since: Instant::now(),
                prepared: None,
                request: None,
                failed: None,
                without_corrections: false,
            });
        }
        self.unprepare();
        if corrections != Corrections::Failed
            && let Some(target) = &mut self.target
        {
            target.without_corrections = false;
        }
        // Also right after the corrections were applied, when their result is checked again.
        if let Some(state) = self.known(sentence) {
            return Some(state);
        }

        let corrected = match corrections {
            Corrections::Known(corrected) => corrected,
            Corrections::NotStarted => return None,
            Corrections::Running => return Some(RewriteState::Waiting),
            Corrections::Failed if self.target.as_ref()?.without_corrections => sentence.to_owned(),
            Corrections::Failed => {
                self.target.as_mut()?.failed = Some(sentence.to_owned());
                return Some(RewriteState::Failed);
            }
        };
        if self.applied.contains(&corrected) || !can_rewrite(&corrected) {
            return None;
        }
        if let Some(state) = self.known(&corrected) {
            return Some(state);
        }
        let is_ready_soon = self.services.as_ref()?.is_ready_soon();
        let target = self.target.as_mut()?;
        if lock(&self.failed).contains(&corrected) {
            target.failed = Some(corrected);
            return Some(RewriteState::Failed);
        }
        if let Some(request) = &target.request
            && request.sentence == corrected
        {
            if !request.task.is_finished() {
                request.reads.send_replace(());
                return Some(RewriteState::Waiting);
            }
            // It stopped because checking was not allowed for a moment, or no service was ready.
            if !is_ready_soon {
                target.since = Instant::now();
            }
        }
        target.request = None;
        if target.since.elapsed() < CURSOR_DEBOUNCE {
            return None;
        }
        if !is_ready_soon {
            target.prepared = Some(corrected);
        }
        Some(RewriteState::Waiting)
    }

    /// Starts the prepared request. Call it right after confirming that checking is still allowed.
    pub fn send(&mut self, runtime: &Runtime, permission: Arc<dyn SendPermission>) {
        if let Some(target) = &mut self.target
            && let Some(rewriter) = &self.rewriter
            && let Some(sentence) = target.prepared.take()
        {
            let rewriter = rewriter.clone();
            let user_words = self.user_words.clone();
            let failed = self.failed.clone();
            let to_send = sentence.clone();
            let reads = watch::Sender::default();
            let dropped = Arc::<AtomicBool>::default();
            let permission: Arc<dyn SendPermission> = Arc::new(UntilReplaced {
                permission,
                reads: reads.subscribe(),
                replaced: dropped.clone(),
            });
            let task = runtime.spawn(async move {
                let mut rewriter = rewriter.lock().await;
                rewriter.set_user_words(&user_words);
                rewriter.transport_mut().permission = Some(permission.clone());
                let request = rewrite_sentence(&mut rewriter, &to_send);
                if while_permitted(&*permission, request).await == Some(Err(Stop::Failed)) {
                    lock(&failed).insert(to_send);
                }
            });
            target.request = Some(Request {
                sentence,
                task,
                reads,
                dropped,
            });
        }
    }

    fn known(&self, sentence: &str) -> Option<RewriteState> {
        let mut rewriter = self.rewriter.as_ref()?.try_lock().ok()?;
        rewriter.set_user_words(&self.user_words);
        Some(match rewriter.cached(sentence)?.clone() {
            RewriteOutcome::Natural => RewriteState::Natural,
            RewriteOutcome::Rewritten { formal, casual } => RewriteState::Ready { formal, casual },
        })
    }
}

#[cfg(test)]
#[path = "rewrite_worker_tests.rs"]
mod tests;
