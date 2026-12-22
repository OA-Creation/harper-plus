use super::*;
use harper_core::{Span, linting::LintKind};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

const FIX: &str = r#"{"fixes":[{"id":1,"text":"Yesterday we went to the office.","changes":[{"old":"go","new":"went","why":"Yesterday requires past tense."}]}]}"#;
type Prompts = Arc<Mutex<Vec<(String, String)>>>;

#[derive(Clone)]
struct FakeTransport {
    calls: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
    prompts: Prompts,
    response: String,
    delay: Duration,
}

impl LlmTransport for FakeTransport {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.prompts
            .lock()
            .unwrap()
            .push((system.to_owned(), user.to_owned()));
        let mut cancellation = CancellationCounter {
            count: self.cancelled.clone(),
            cancelled: true,
        };
        tokio::time::sleep(self.delay).await;
        cancellation.cancelled = false;
        Ok(if user.contains("Today we go") {
            r#"{"fixes":[{"id":1,"text":"Today we went to the office.","changes":[{"old":"go","new":"went","why":"Past tense."}]}]}"#.to_owned()
        } else {
            self.response.clone()
        })
    }
}

struct FailingTransport {
    calls: Arc<AtomicUsize>,
}

impl LlmTransport for FailingTransport {
    async fn complete(&self, _system: &str, _user: &str) -> anyhow::Result<String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(anyhow::anyhow!("simulated request failure"))
    }
}

struct CancellationCounter {
    count: Arc<AtomicUsize>,
    cancelled: bool,
}

impl Drop for CancellationCounter {
    fn drop(&mut self) {
        if self.cancelled {
            self.count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn settings(enabled: bool) -> AiSettings {
    AiSettings {
        enabled,
        ..AiSettings::default()
    }
}

fn worker(
    response: &str,
    delay: Duration,
    calls: Arc<AtomicUsize>,
    cancelled: Arc<AtomicUsize>,
    prompts: Prompts,
) -> LlmWorker<FakeTransport> {
    let response = response.to_owned();
    LlmWorker::new(move |_| {
        Some(FakeTransport {
            calls: calls.clone(),
            cancelled: cancelled.clone(),
            prompts: prompts.clone(),
            response: response.clone(),
            delay,
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn tick_with<T: LlmTransport + 'static>(
    worker: &mut LlmWorker<T>,
    app_id: &str,
    target_id: usize,
    input_source_version: u64,
    text: &str,
    input_source_allowed: bool,
    app_ai_enabled: bool,
    ai_settings: &AiSettings,
    dialect: Dialect,
    dictionary: &MutableDictionary,
) -> Vec<Lint> {
    worker.lints(LlmCheckRequest {
        app_id: Some(app_id),
        target_id: Some(target_id),
        input_source_version,
        text,
        input_source_allowed,
        app_ai_enabled,
        settings: ai_settings,
        dialect,
        dictionary,
    })
}

fn tick<T: LlmTransport + 'static>(
    worker: &mut LlmWorker<T>,
    text: &str,
    enabled: bool,
) -> Vec<Lint> {
    tick_with(
        worker,
        "org.example.Editor",
        1,
        0,
        text,
        true,
        true,
        &settings(enabled),
        Dialect::American,
        &MutableDictionary::new(),
    )
}

fn target_key(app_id: &str, target_id: usize) -> TargetKey {
    TargetKey {
        app_id: app_id.to_owned(),
        target_id,
    }
}

fn make_due<T: LlmTransport + 'static>(worker: &mut LlmWorker<T>, app_id: &str, target_id: usize) {
    worker
        .states
        .get_mut(&target_key(app_id, target_id))
        .expect("target state should exist")
        .first_seen = Instant::now() - SENTENCE_DEBOUNCE;
}

fn start_now<T: LlmTransport + 'static>(worker: &mut LlmWorker<T>, text: &str) {
    tick(worker, text, true);
    make_due(worker, "org.example.Editor", 1);
    tick(worker, text, true);
}

fn wait_for_calls(calls: &AtomicUsize, expected: usize) {
    for _ in 0..400 {
        if calls.load(Ordering::SeqCst) >= expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for_cancellations(cancelled: &AtomicUsize, expected: usize) {
    for _ in 0..400 {
        if cancelled.load(Ordering::SeqCst) >= expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn poll_one<T: LlmTransport + 'static>(worker: &mut LlmWorker<T>, text: &str) -> Vec<Lint> {
    worker.begin_pass();
    let lints = tick(worker, text, true);
    worker.complete_pass();
    lints
}

fn wait_for_lints<T: LlmTransport + 'static>(worker: &mut LlmWorker<T>, text: &str) -> Vec<Lint> {
    for _ in 0..1_000 {
        let lints = poll_one(worker, text);
        if !lints.is_empty() {
            return lints;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Vec::new()
}

#[test]
fn merges_only_non_overlapping_ai_lints() {
    let local = Lint {
        span: Span::new(5, 7),
        lint_kind: LintKind::Grammar,
        ..Lint::default()
    };
    let ai = |start, end| Lint {
        span: Span::new(start, end),
        lint_kind: LintKind::Grammar,
        ..Lint::default()
    };
    let mut organized = BTreeMap::from([("Local".to_owned(), vec![local.clone()])]);

    merge_llm_lints(&mut organized, vec![ai(4, 6), ai(9, 11)]);

    assert_eq!(organized["Local"], [local]);
    assert_eq!(organized[LLM_ORIGIN_TAG], [ai(9, 11)]);
}

#[test]
fn disabled_ai_input_source_and_app_do_not_send_requests() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::ZERO,
        calls.clone(),
        Arc::default(),
        Arc::default(),
    );
    assert!(tick(&mut worker, "Yesterday we go to the office.", false).is_empty());
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        "Yesterday we go to the office.",
        false,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        "Yesterday we go to the office.",
        true,
        false,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn missing_key_does_not_send_requests() {
    let mut worker = LlmWorker::<FakeTransport>::new(|_| None);
    assert!(tick(&mut worker, "Yesterday we go to the office.", true).is_empty());
}

#[test]
fn failed_request_does_not_retry_until_text_changes() {
    let calls = Arc::new(AtomicUsize::new(0));
    let transport_calls = calls.clone();
    let mut worker = LlmWorker::new(move |_| {
        Some(FailingTransport {
            calls: transport_calls.clone(),
        })
    });
    let text = "Yesterday we go to the office.";
    start_now(&mut worker, text);
    wait_for_calls(&calls, 1);

    for _ in 0..20 {
        poll_one(&mut worker, text);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let changed_text = "Today we go to the office.";
    tick(&mut worker, changed_text, true);
    make_due(&mut worker, "org.example.Editor", 1);
    tick(&mut worker, changed_text, true);
    wait_for_calls(&calls, 2);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn request_uses_the_dialect_and_user_dictionary_words() {
    let calls = Arc::new(AtomicUsize::new(0));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let mut worker = worker(
        FIX,
        Duration::ZERO,
        calls.clone(),
        Arc::default(),
        prompts.clone(),
    );
    let mut dictionary = MutableDictionary::new();
    dictionary.append_word_str("Jira", harper_core::DictWordMetadata::default());
    let text = "Jira is a helpful project.";
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        text,
        true,
        true,
        &settings(true),
        Dialect::British,
        &dictionary,
    );
    make_due(&mut worker, "org.example.Editor", 1);
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        text,
        true,
        true,
        &settings(true),
        Dialect::British,
        &dictionary,
    );
    wait_for_calls(&calls, 1);

    let (system, user) = prompts.lock().unwrap()[0].clone();
    assert!(system.contains("British English"));
    assert!(user.contains("These words are correct; keep them unchanged: Jira."));
}

#[test]
fn changing_app_or_target_cancels_work_not_seen_in_the_complete_pass() {
    for (app_id, target_id) in [("org.example.OtherEditor", 1), ("org.example.Editor", 2)] {
        let calls = Arc::new(AtomicUsize::new(0));
        let cancelled = Arc::new(AtomicUsize::new(0));
        let mut worker = worker(
            FIX,
            Duration::from_secs(5),
            calls.clone(),
            cancelled.clone(),
            Arc::default(),
        );
        start_now(&mut worker, "Yesterday we go to the office.");
        wait_for_calls(&calls, 1);

        worker.begin_pass();
        tick_with(
            &mut worker,
            app_id,
            target_id,
            0,
            "Hi.",
            true,
            true,
            &settings(true),
            Dialect::American,
            &MutableDictionary::new(),
        );
        worker.complete_pass();

        wait_for_cancellations(&cancelled, 1);
        assert_eq!(cancelled.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn changing_the_input_source_aborts_the_in_flight_request() {
    let calls = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::from_secs(5),
        calls.clone(),
        cancelled.clone(),
        Arc::default(),
    );
    start_now(&mut worker, "Yesterday we go to the office.");
    wait_for_calls(&calls, 1);
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        1,
        "Yesterday we go to the office.",
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );

    wait_for_cancellations(&cancelled, 1);
    assert_eq!(cancelled.load(Ordering::SeqCst), 1);
}

#[test]
fn stale_results_are_dropped_for_generation_source_and_text_mismatches() {
    let mut worker = LlmWorker::<FakeTransport>::new(|_| None);
    let key = target_key("org.example.Editor", 1);
    worker.input_source_version = Some(4);
    worker.states.insert(
        key.clone(),
        TargetState {
            generation: 10,
            active: None,
            attempted: true,
            input_source_version: 4,
            text: "current text".to_owned(),
            first_seen: Instant::now(),
            lints: Vec::new(),
            seen_this_pass: true,
        },
    );

    let lint = Lint {
        span: Span::new(0, 1),
        lint_kind: LintKind::Grammar,
        ..Lint::default()
    };
    for result in [
        WorkerResult {
            generation: 9,
            key: key.clone(),
            input_source_version: 4,
            text: "current text".to_owned(),
            lints: vec![lint.clone()],
        },
        WorkerResult {
            generation: 10,
            key: key.clone(),
            input_source_version: 3,
            text: "current text".to_owned(),
            lints: vec![lint.clone()],
        },
        WorkerResult {
            generation: 10,
            key: key.clone(),
            input_source_version: 4,
            text: "old text".to_owned(),
            lints: vec![lint.clone()],
        },
    ] {
        worker.results_tx.send(result).unwrap();
    }
    worker.collect_results();
    assert!(worker.states[&key].lints.is_empty());

    worker.states.get_mut(&key).unwrap().seen_this_pass = false;
    worker
        .results_tx
        .send(WorkerResult {
            generation: 10,
            key: key.clone(),
            input_source_version: 4,
            text: "current text".to_owned(),
            lints: vec![lint.clone()],
        })
        .unwrap();
    worker.collect_results();
    assert!(worker.states[&key].lints.is_empty());

    worker.states.get_mut(&key).unwrap().seen_this_pass = true;
    worker
        .results_tx
        .send(WorkerResult {
            generation: 10,
            key: key.clone(),
            input_source_version: 4,
            text: "current text".to_owned(),
            lints: vec![lint.clone()],
        })
        .unwrap();
    worker.collect_results();
    assert_eq!(worker.states[&key].lints, [lint]);
}

#[test]
fn returns_the_corrected_word_and_reason_from_a_mock_transport() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::ZERO,
        calls.clone(),
        Arc::default(),
        Arc::default(),
    );
    let lints = wait_for_lints(&mut worker, "Yesterday we go to the office.");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].span, Span::new(13, 15));
    assert_eq!(lints[0].message, "Yesterday requires past tense.");
}

#[test]
fn alternating_targets_both_finish_with_one_request_each() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::ZERO,
        calls.clone(),
        Arc::default(),
        Arc::default(),
    );
    let yesterday = "Yesterday we go to the office.";
    let today = "Today we go to the office.";

    worker.begin_pass();
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        yesterday,
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    make_due(&mut worker, "org.example.Editor", 1);
    tick_with(
        &mut worker,
        "org.example.Editor",
        1,
        0,
        yesterday,
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    tick_with(
        &mut worker,
        "org.example.Editor",
        2,
        0,
        today,
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    make_due(&mut worker, "org.example.Editor", 2);
    tick_with(
        &mut worker,
        "org.example.Editor",
        2,
        0,
        today,
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    worker.complete_pass();

    wait_for_calls(&calls, 2);
    let mut first = Vec::new();
    let mut second = Vec::new();
    for _ in 0..200 {
        worker.begin_pass();
        first = tick_with(
            &mut worker,
            "org.example.Editor",
            1,
            0,
            yesterday,
            true,
            true,
            &settings(true),
            Dialect::American,
            &MutableDictionary::new(),
        );
        second = tick_with(
            &mut worker,
            "org.example.Editor",
            2,
            0,
            today,
            true,
            true,
            &settings(true),
            Dialect::American,
            &MutableDictionary::new(),
        );
        worker.complete_pass();
        if !first.is_empty() && !second.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].span, Span::new(13, 15));
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].span, Span::new(9, 11));
}

#[test]
fn switching_away_and_back_reuses_the_sentence_cache() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::ZERO,
        calls.clone(),
        Arc::default(),
        Arc::default(),
    );
    let text = "Yesterday we go to the office.";
    let lints = wait_for_lints(&mut worker, text);
    assert_eq!(lints.len(), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    worker.begin_pass();
    tick_with(
        &mut worker,
        "org.example.OtherEditor",
        1,
        0,
        "Hi.",
        true,
        true,
        &settings(true),
        Dialect::American,
        &MutableDictionary::new(),
    );
    worker.complete_pass();

    let mut cached = Vec::new();
    for _ in 0..200 {
        worker.begin_pass();
        cached = tick_with(
            &mut worker,
            "org.example.Editor",
            1,
            1,
            text,
            true,
            true,
            &settings(true),
            Dialect::American,
            &MutableDictionary::new(),
        );
        worker.complete_pass();
        if !cached.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(cached.len(), 1);
    assert_eq!(cached[0].message, "Yesterday requires past tense.");
}

#[test]
fn changing_text_aborts_the_request_and_rejects_old_results() {
    let calls = Arc::new(AtomicUsize::new(0));
    let cancelled = Arc::new(AtomicUsize::new(0));
    let mut worker = worker(
        FIX,
        Duration::from_millis(250),
        calls.clone(),
        cancelled.clone(),
        Arc::default(),
    );
    let first = "Yesterday we go to the office.";
    start_now(&mut worker, first);
    wait_for_calls(&calls, 1);
    tick(&mut worker, "Today we go to the office.", true);
    let lints = wait_for_lints(&mut worker, "Today we go to the office.");

    wait_for_cancellations(&cancelled, 1);
    assert!(cancelled.load(Ordering::SeqCst) >= 1);
    assert_eq!(lints.len(), 1);
    assert_eq!(lints[0].span, Span::new(9, 11));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
