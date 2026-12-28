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

#[test]
fn every_sentence_of_an_applied_version_counts() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = format!("Thanks for the update. {LUNCH}");
    poll(&mut worker, &text);
    worker.rewrite_applied(&text);
    finish(&mut worker, &text);
    for cursor in [3, text.len()] {
        assert_eq!(settled(&mut worker, &text, cursor), None);
    }
    assert!(sent(&transport).is_empty());
}

#[test]
fn a_short_applied_version_counts() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    worker.rewrite_applied("Thanks for that. Meet at 5?");
    let text = "Hi Tom,\nMeet at 5?";
    finish(&mut worker, text);
    assert_eq!(settled(&mut worker, text, text.len()), None);
    assert!(sent(&transport).is_empty());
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
fn a_pause_after_a_usage_limit_does_not_fail_the_corrections() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    transport.paused.store(true, SeqCst);
    assert_eq!(
        answered(&mut worker, YESTERDAY, 3),
        Some(RewriteState::Failed)
    );
    let text = format!("{YESTERDAY} {LUNCH}");
    for _ in 0..2 {
        finish(&mut worker, &text);
        assert!(!worker.failed(&text));
    }
    transport.paused.store(false, SeqCst);
    assert_eq!(finish(&mut worker, &text).len(), 1);
    assert!(!worker.failed(&text));
    assert_eq!(transport.requests(), 2);
}

#[test]
fn a_failed_sentence_is_sent_again_only_when_the_user_asks() {
    let transport = FakeTransport::default();
    transport.rewrites_fail.store(true, SeqCst);
    let mut worker = transport.worker();
    for _ in 0..3 {
        finish(&mut worker, YESTERDAY);
        assert_eq!(
            answered(&mut worker, YESTERDAY, 3),
            Some(RewriteState::Failed)
        );
        // The corrections are still there.
        assert_eq!(poll(&mut worker, YESTERDAY).len(), 1);
        assert!(!worker.failed(YESTERDAY));
        worker.cancel();
    }
    assert_eq!(sent(&transport).len(), 1);

    transport.rewrites_fail.store(false, SeqCst);
    finish(&mut worker, YESTERDAY);
    settled(&mut worker, YESTERDAY, 3);
    worker.retry_rewrite();
    assert_eq!(answered(&mut worker, YESTERDAY, 3), ready(CORRECTED));
    assert_eq!(sent(&transport).len(), 2);
}

#[test]
fn failed_corrections_send_nothing_until_the_user_asks() {
    let transport = FakeTransport::default();
    transport.fails.store(true, SeqCst);
    let mut worker = transport.worker();
    finish(&mut worker, YESTERDAY);
    assert_eq!(
        answered(&mut worker, YESTERDAY, 3),
        Some(RewriteState::Failed)
    );
    assert!(sent(&transport).is_empty());

    worker.retry_rewrite();
    assert_eq!(answered(&mut worker, YESTERDAY, 3), ready(YESTERDAY));
    assert_eq!(sent(&transport), [YESTERDAY]);
}

#[test]
fn a_retry_counts_only_for_the_failure_that_the_user_saw() {
    let transport = FakeTransport::default();
    transport.rewrites_fail.store(true, SeqCst);
    let mut worker = transport.worker();
    let text = format!("Hi Tom,\n{YESTERDAY}");
    finish(&mut worker, &text);
    answered(&mut worker, &text, 20);
    worker.retry_rewrite();
    answered(&mut worker, &text, 20);
    let before = sent(&transport).len();

    // Otherwise the sentence is not sent for this reason alone.
    lock(&worker.rewrites.failed).clear();
    transport.fails.store(true, SeqCst);
    let text = format!("Hi Tim,\n{YESTERDAY}");
    poll(&mut worker, &text);
    state(&mut worker, &text, 20);
    finish(&mut worker, &text);
    assert_eq!(settled(&mut worker, &text, 20), Some(RewriteState::Failed));
    assert_eq!((before, sent(&transport).len()), (2, 2));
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

#[test]
fn an_applied_version_is_never_sent_also_after_other_answers_and_settings() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    worker.rewrite_applied(LUNCH);
    // The version can still get corrections.
    worker.rewrite_applied(&format!("We did it. {CORRECTED}"));
    for _ in 0..2 {
        for text in [LUNCH, YESTERDAY] {
            finish(&mut worker, text);
            assert_eq!(settled(&mut worker, text, 3), None);
        }
        worker
            .rewrites
            .replace_rewriter(None, Default::default(), Dialect::American);
    }
    assert!(sent(&transport).is_empty());
}

#[test]
fn unsuitable_sentences_are_not_sent() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    for text in [
        "We go.",
        "We had\tlunch with Ann.",
        "We `run` it and then we",
    ] {
        poll(&mut worker, text);
        finish(&mut worker, text);
        assert_eq!(settled(&mut worker, text, 3), None, "{text}");
    }
    assert!(sent(&transport).is_empty());
}

#[test]
fn only_an_open_strip_asks_for_the_versions() {
    let transport = FakeTransport::default();
    let mut worker = transport.worker();
    let text = format!("{LUNCH} {LUNCH}");
    finish(&mut worker, &text);
    let cursor = crate::os_broker::TextCursor {
        app_id: "org.example.Chat".to_owned(),
        text: text.clone(),
        offset: text.len(),
        line: crate::rect::Rect::new(0.0, 0.0, 1.0, 1.0),
        window: crate::rect::Rect::new(0.0, 0.0, 1.0, 1.0),
    };
    let mut settings = crate::config::RewriteSettings {
        shown: Some(true),
        ..Default::default()
    };
    let mut content = |worker: &mut Worker, open| {
        settings.open.insert(cursor.app_id.clone(), open);
        let content = crate::strip_for_cursor(worker, &settings, Some(&cursor));
        worker.send(|| true);
        content
    };
    use crate::highlighter::StripContent;

    assert_eq!(content(&mut worker, false), Some(StripContent::Folded));
    assert!(worker.rewrites.target.is_none());
    let mut shown = None;
    wait_until("the versions are shown", || {
        shown = content(&mut worker, true);
        matches!(&shown, Some(StripContent::Open { view, .. }) if view.state != RewriteState::Waiting)
    });
    let Some(StripContent::Open { view, among_others }) = shown else {
        unreachable!()
    };
    assert_eq!(Some(view.state), ready(LUNCH));
    assert!(among_others);
    assert_eq!(sent(&transport).len(), 1);

    assert_eq!(content(&mut worker, false), Some(StripContent::Folded));
    assert!(worker.rewrites.target.is_none());

    // Turning the menu switch off stops an open strip.
    settings.open.insert(cursor.app_id.clone(), true);
    assert!(worker.rewrite(&text, text.len()).is_some());
    assert!(worker.rewrites.target.is_some());
    settings.shown = None;
    let content = crate::strip_for_cursor(&mut worker, &settings, Some(&cursor));
    assert_eq!(content, None);
    assert!(worker.rewrites.target.is_none());
}
