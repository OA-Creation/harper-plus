use super::*;
use crate::llm_worker::{
    LlmWorker,
    tests::{FakeTransport, YESTERDAY, finish, poll, wait_until},
};
use std::sync::atomic::Ordering::SeqCst;

const CORRECTED: &str = "Yesterday we went to the office.";
const LUNCH: &str = "We had lunch there with Ann.";

type Worker = LlmWorker<FakeTransport>;

fn state(worker: &mut Worker, text: &str, cursor: usize) -> Option<RewriteState> {
    let state = worker.rewrite(text, cursor).map(|view| view.state);
    worker.send(|| true);
    state
}

/// The state once the cursor has rested in its sentence, without waiting for the answer.
fn settled(worker: &mut Worker, text: &str, cursor: usize) -> Option<RewriteState> {
    state(worker, text, cursor);
    if let Some(target) = &mut worker.rewrites.target {
        target.since -= CURSOR_DEBOUNCE;
    }
    state(worker, text, cursor)
}

fn answered(worker: &mut Worker, text: &str, cursor: usize) -> Option<RewriteState> {
    settled(worker, text, cursor);
    wait_until("the rewrite ends", || {
        let target = worker.rewrites.target.as_ref().unwrap();
        target
            .request
            .as_ref()
            .is_none_or(|request| request.task.is_finished())
    });
    state(worker, text, cursor)
}

fn ready(sentence: &str) -> Option<RewriteState> {
    let version = |start: &str| {
        Some(Rewrite {
            text: format!("{start}, {sentence}"),
            note: String::new(),
        })
    };
    Some(RewriteState::Ready {
        formal: version("Formally"),
        casual: version("Well"),
    })
}

fn sent(transport: &FakeTransport) -> Vec<String> {
    transport.rewrites.lock().unwrap().clone()
}

#[test]
fn the_corrected_sentence_is_sent_once_after_the_corrections() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    poll(&mut worker, YESTERDAY);
    assert_eq!(settled(&mut worker, YESTERDAY, 3), None);
    assert!(sent(&transport).is_empty());

    assert_eq!(finish(&mut worker, YESTERDAY).len(), 1);
    assert_eq!(
        state(&mut worker, YESTERDAY, 3),
        Some(RewriteState::Waiting)
    );
    assert_eq!(answered(&mut worker, YESTERDAY, 3), ready(CORRECTED));
    // Applying the corrections, going away and coming back cost nothing.
    poll(&mut worker, CORRECTED);
    assert_eq!(state(&mut worker, CORRECTED, 3), ready(CORRECTED));
    worker.cancel();
    finish(&mut worker, YESTERDAY);
    assert_eq!(state(&mut worker, YESTERDAY, 3), ready(CORRECTED));
    assert_eq!(sent(&transport), [CORRECTED]);
}

#[test]
fn a_new_check_stops_the_rewrite_and_goes_first() {
    let transport = FakeTransport::default();
    transport.rewrites_wait.store(true, SeqCst);
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    settled(&mut worker, YESTERDAY, 3);
    wait_until("the rewrite starts", || sent(&transport).len() == 1);

    // The sentence stays the same while the text grows.
    let text = format!("{YESTERDAY} {LUNCH}");
    poll(&mut worker, &text);
    settled(&mut worker, &text, 3);
    finish(&mut worker, &text);
    assert_eq!(transport.requests(), 2);
    assert_eq!(transport.aborted.load(SeqCst), 1);
    transport.rewrites_wait.store(false, SeqCst);
    assert_eq!(answered(&mut worker, &text, 3), ready(CORRECTED));
}

#[test]
fn failed_corrections_send_nothing() {
    let transport = FakeTransport::default();
    transport.fails.store(true, SeqCst);
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    assert_eq!(
        answered(&mut worker, YESTERDAY, 3),
        Some(RewriteState::Failed)
    );
    assert!(sent(&transport).is_empty());
}

#[test]
fn only_the_sentence_where_the_cursor_rests_is_sent() {
    let transport = FakeTransport::default();
    transport.rewrites_wait.store(true, SeqCst);
    let mut worker = transport.worker();
    let text = format!("{YESTERDAY} {LUNCH}");
    finish(&mut worker, &text);
    state(&mut worker, &text, 3);
    state(&mut worker, &text, 40);
    assert!(sent(&transport).is_empty());

    settled(&mut worker, &text, 40);
    wait_until("the rewrite starts", || sent(&transport) == [LUNCH]);
    state(&mut worker, &text, 3);
    wait_until("the old rewrite is aborted", || {
        transport.aborted.load(SeqCst) == 1
    });
    transport.rewrites_wait.store(false, SeqCst);
    assert_eq!(answered(&mut worker, &text, 3), ready(CORRECTED));
    let view = worker.rewrite(&text, 3).unwrap();
    assert_eq!(
        (view.span, view.sentence.as_str()),
        (Span::new(0, 30), YESTERDAY)
    );
}

#[test]
fn cancelling_or_folding_aborts_the_request() {
    for stop in [LlmWorker::cancel, LlmWorker::cancel_rewrite] {
        let transport = FakeTransport::default();
        transport.rewrites_wait.store(true, SeqCst);
        let mut worker = transport.worker();
        finish(&mut worker, YESTERDAY);
        settled(&mut worker, YESTERDAY, 3);
        wait_until("the rewrite starts", || sent(&transport).len() == 1);
        stop(&mut worker);
        wait_until("the rewrite is aborted", || {
            transport.aborted.load(SeqCst) == 1
        });
    }
}

#[test]
fn nothing_is_sent_without_permission() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    let prepare = |worker: &mut Worker| {
        worker.rewrite(YESTERDAY, 3);
        worker.rewrites.target.as_mut().unwrap().since -= CURSOR_DEBOUNCE;
        assert_eq!(
            worker.rewrite(YESTERDAY, 3).unwrap().state,
            RewriteState::Waiting
        );
    };
    prepare(&mut worker);
    worker.unprepare();
    worker.send(|| true);
    prepare(&mut worker);
    worker.send(|| false);
    wait_until("the rewrite ends", || {
        let target = worker.rewrites.target.as_ref().unwrap();
        target.request.as_ref().unwrap().task.is_finished()
    });
    assert!(sent(&transport).is_empty());
    // It is not a failure, so it starts by itself after another pause.
    assert_eq!(state(&mut worker, YESTERDAY, 3), None);
    assert_eq!(answered(&mut worker, YESTERDAY, 3), ready(CORRECTED));
}

#[test]
fn a_missing_key_shows_and_sends_nothing() {
    let transport = FakeTransport::default();
    transport.no_key.store(true, SeqCst);
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    assert_eq!(settled(&mut worker, YESTERDAY, 3), None);
    assert!(sent(&transport).is_empty());
}
