//! Decides when the sentence at the cursor is sent for its formal and casual versions.
//!
//! The corrections come first. Requests to one service and model wait for each other, so none starts
//! here while the AI check has something to send, and a new check stops the one that is running.

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use harper_core::Span;
use harper_llm::{Rewrite, RewriteOutcome, Rewriter, rewrite::can_rewrite};
use tokio::{runtime::Runtime, sync::Mutex, task::JoinHandle};

use crate::ai_services::{GatedTransport, ServiceTransport};
use crate::llm_worker::{
    Corrections, FailedTexts, NotConfirmed, SendPermission, is_key_failure, lock, while_permitted,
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
}

impl Drop for Request {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct RewriteWorker<T: ServiceTransport> {
    // Only the request locks this for longer, and at most one exists.
    rewriter: Option<Arc<Mutex<Rewriter<GatedTransport<T>>>>>,
    target: Option<Target>,
    /// Sentences whose request failed. They are sent again only when the user asks.
    failed: FailedTexts,
    /// Versions that the user put into a text. They are never sent, also with other settings.
    applied: HashSet<String>,
}

impl<T: ServiceTransport> RewriteWorker<T> {
    pub fn new() -> Self {
        Self {
            rewriter: None,
            target: None,
            failed: FailedTexts::default(),
            applied: HashSet::new(),
        }
    }

    /// Forgets all answers, because they depend on the settings.
    pub fn replace_rewriter(&mut self, rewriter: Option<Rewriter<GatedTransport<T>>>) {
        self.cancel();
        // A stopped request can still write to the old one.
        self.failed = FailedTexts::default();
        self.rewriter = rewriter.map(|rewriter| Arc::new(Mutex::new(rewriter)));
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
        let target = self.target.as_mut()?;
        if lock(&self.failed).contains(&corrected) {
            target.failed = Some(corrected);
            return Some(RewriteState::Failed);
        }
        if let Some(request) = &target.request
            && request.sentence == corrected
        {
            if !request.task.is_finished() {
                return Some(RewriteState::Waiting);
            }
            // It stopped because checking was not allowed for a moment.
            target.since = Instant::now();
        }
        target.request = None;
        if target.since.elapsed() < CURSOR_DEBOUNCE {
            return None;
        }
        target.prepared = Some(corrected);
        Some(RewriteState::Waiting)
    }

    /// Starts the prepared request. Call it right after confirming that checking is still allowed.
    pub fn send(&mut self, runtime: &Runtime, permission: Arc<dyn SendPermission>) {
        if let Some(target) = &mut self.target
            && let Some(rewriter) = &self.rewriter
            && let Some(sentence) = target.prepared.take()
        {
            let rewriter = rewriter.clone();
            let failed = self.failed.clone();
            let to_send = sentence.clone();
            let task = runtime.spawn(async move {
                let mut rewriter = rewriter.lock().await;
                rewriter.transport_mut().permission = Some(permission.clone());
                let result = while_permitted(&*permission, rewriter.rewrite(&to_send)).await;
                if let Some(Err(error)) = result
                    && !error.is::<NotConfirmed>()
                    && !is_key_failure(&error)
                {
                    lock(&failed).insert(to_send);
                }
            });
            target.request = Some(Request { sentence, task });
        }
    }

    fn known(&self, sentence: &str) -> Option<RewriteState> {
        let mut rewriter = self.rewriter.as_ref()?.try_lock().ok()?;
        Some(match rewriter.cached(sentence)?.clone() {
            RewriteOutcome::Natural => RewriteState::Natural,
            RewriteOutcome::Rewritten { formal, casual } => RewriteState::Ready { formal, casual },
        })
    }
}

#[cfg(test)]
#[path = "rewrite_worker_tests.rs"]
mod tests;
