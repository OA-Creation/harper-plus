//! Real clients against fake services on this computer. A cloud service is one that `runs_elsewhere`.

use super::*;
use crate::ai_route::ANSWER_LIMIT;
use crate::config::{AiProvider, Config};
use crate::llm_worker::{AiTransport, LlmCheckRequest, LlmWorker, transport_to};
use crate::rewrite_worker::RewriteState;
use harper_ai_client::{ApiKey, KeyStore, PausingKeyStore, Service, StoreError};
use harper_core::{Dialect, IgnoredLints, spell::MutableDictionary};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread::sleep,
};

const WALK: &str = "They walk to the office.";
const LUNCH: &str = "We had lunch there with Ann.";
const TRAIN: &str = "The train leaves at noon.";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Works,
    Status(u16),
    Unreadable,
    CutOff,
    /// Gives versions of a sentence that have another meaning.
    Unsafe,
    /// Answers only the request that loads the model.
    Slow,
    SlowToLoad,
    /// Ollama says that the model is on another server.
    Remote,
    /// Fails when asked where the model runs.
    Unknown,
    /// Works, but gives this status to a request for JSON only, or closes the connection.
    NoJson(Option<u16>),
    /// Needs more than half of the limit for each answer, which is empty for JSON only.
    Halfway,
    /// Refuses a request for JSON only, and is `Remote` from then on.
    Moves,
    /// Gives this answer when asked where the model runs, and works.
    Says(u16, &'static str),
}

/// Records every request that it gets.
struct Server {
    address: String,
    mode: Arc<StdMutex<Mode>>,
    requests: Arc<StdMutex<Vec<(String, Value)>>>,
}

impl Server {
    fn new(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = Self {
            address: format!("http://{}", listener.local_addr().unwrap()),
            mode: Arc::new(StdMutex::new(mode)),
            requests: Arc::default(),
        };
        let (mode, requests) = (server.mode.clone(), server.requests.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (mode, requests) = (mode.clone(), requests.clone());
                std::thread::spawn(move || answer(stream.unwrap(), &mode, &requests));
            }
        });
        server
    }

    fn entry(&self, local: bool) -> AiServiceEntry {
        AiServiceEntry {
            id: self.address.clone(),
            name: "Example".to_owned(),
            provider: AiProvider::OpenAiCompatible,
            service_address: self.address.clone(),
            model: "writer".to_owned(),
            level: None,
            enabled: true,
            runs_elsewhere: !local,
        }
    }

    fn set(&self, mode: Mode) {
        *lock(&self.mode) = mode;
    }

    /// The sentences of each request with user text.
    fn sentences(&self) -> Vec<Vec<String>> {
        let requests = lock(&self.requests);
        let texts = requests.iter().map(|(_, body)| sentences_of(body));
        texts.filter(|sentences| !sentences.is_empty()).collect()
    }

    /// Whether each request with user text asked for JSON only.
    fn json_only(&self) -> Vec<bool> {
        let requests = lock(&self.requests);
        let texts = requests.iter().map(|(_, body)| body);
        texts
            .filter(|body| !sentences_of(body).is_empty())
            .map(wants_json)
            .collect()
    }

    fn loads(&self) -> usize {
        let requests = lock(&self.requests);
        requests.iter().filter(|(_, body)| is_load(body)).count()
    }
}

fn is_load(body: &Value) -> bool {
    body["max_tokens"] == 1
}

fn wants_json(body: &Value) -> bool {
    body.get("response_format").is_some()
}

fn sentences_of(body: &Value) -> Vec<String> {
    let text = body.to_string();
    [WALK, LUNCH, TRAIN]
        .into_iter()
        .filter(|sentence| text.contains(sentence))
        .map(str::to_owned)
        .collect()
}

fn answer(
    mut stream: TcpStream,
    current: &StdMutex<Mode>,
    requests: &StdMutex<Vec<(String, Value)>>,
) -> Option<()> {
    let mut request = Vec::new();
    let mut buffer = [0; 4096];
    let (path, body) = loop {
        let count = stream.read(&mut buffer).ok().filter(|count| *count > 0)?;
        request.extend_from_slice(&buffer[..count]);
        let text = String::from_utf8_lossy(&request);
        if let Some((head, body)) = text.split_once("\r\n\r\n")
            && let Ok(body) = serde_json::from_str::<Value>(body)
        {
            break (head.split(' ').nth(1)?.to_owned(), body);
        }
    };
    let asks_where = path == "/api/show";
    let load = is_load(&body);
    let json_only = wants_json(&body);
    lock(requests).push((path, body));
    let mode = *lock(current);
    let content = |text: &str| json!({"choices": [{"message": {"content": text}}]}).to_string();
    let (status, body) = match mode {
        Mode::Status(status) => (status, "{}".to_owned()),
        Mode::Says(status, body) if asks_where => (status, body.to_owned()),
        Mode::Unknown if asks_where => (500, "{}".to_owned()),
        Mode::Remote if asks_where => (200, r#"{"remote_host":"https://a.example"}"#.to_owned()),
        _ if asks_where => (404, "{}".to_owned()),
        Mode::Slow if load => (200, content("Hi")),
        Mode::Slow | Mode::SlowToLoad => {
            // Ends when the client gives up.
            let _ = stream.read(&mut buffer);
            return None;
        }
        Mode::Moves if json_only => {
            *lock(current) = Mode::Remote;
            (400, "{}".to_owned())
        }
        Mode::NoJson(Some(status)) if json_only => (status, "{}".to_owned()),
        Mode::NoJson(None) if json_only => return None,
        Mode::Halfway => {
            if !load {
                sleep(ANSWER_LIMIT * 3 / 5);
            }
            (200, content(if json_only { "" } else { "{}" }))
        }
        Mode::Unreadable => (200, content("Sorry?")),
        Mode::CutOff => (200, content(r#"{"fixes":[{"id":1,"te"#)),
        Mode::Unsafe => (200, content(r#"{"formal":{"text":"They won't walk."}}"#)),
        _ => (200, content(r#"{"fixes":[],"natural":true}"#)),
    };
    let length = body.len();
    write!(
        stream,
        "HTTP/1.1 {status} Fake\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
    .ok()
}

struct NoKeys;

impl KeyStore for NoKeys {
    fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
        Ok(None)
    }
    fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
        unreachable!()
    }
    fn delete(&self, _: &Service) -> Result<(), StoreError> {
        unreachable!()
    }
}

fn transport(entry: &AiServiceEntry) -> Option<AiTransport> {
    transport_to(entry, Arc::new(NoKeys))
}

/// Sends `text` to the first of `entries`.
async fn send(
    entries: &[AiServiceEntry],
    text: &str,
    permission: impl SendPermission,
) -> anyhow::Result<String> {
    let mut transport = AiServices::new(entries, transport).unwrap().transport();
    transport.permission = Some(Arc::new(permission));
    transport.complete("Check this.", text).await
}

async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(30), "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn a_local_service_gets_text_only_when_it_runs_the_model_here() {
    for (mode, failure) in [
        (Mode::Works, None),
        (Mode::Remote, Some(Failure::Elsewhere)),
        (Mode::Unknown, Some(Failure::Server)),
        (Mode::Status(401), Some(Failure::Credentials)),
    ] {
        let server = Server::new(mode);
        let result = send(&[server.entry(true)], WALK, || true).await;
        assert_eq!(result.err().as_ref().and_then(failure_of), failure);
        let sent = usize::from(failure.is_none());
        assert_eq!(server.sentences().len(), sent, "{mode:?}");
        assert_eq!(lock(&server.requests).len(), 1 + sent, "{mode:?}");
    }
}

#[tokio::test]
async fn servers_other_than_ollama_get_text_although_they_do_not_know_the_question() {
    for (status, body, gets_text) in [
        // LM Studio answers unknown paths like this.
        (
            200,
            r#"{"error":"Unexpected endpoint or method. (POST /api/show)"}"#,
            true,
        ),
        // KoboldCpp imitates Ollama.
        (
            200,
            r#"{"capabilities":["completion"],"details":{},"model_info":{}}"#,
            true,
        ),
        // MLX and Jan, llama.cpp, vLLM.
        (404, "Not Found", true),
        (
            404,
            r#"{"error":{"code":404,"message":"File Not Found"}}"#,
            true,
        ),
        (404, r#"{"detail":"Not Found"}"#, true),
        (400, "", true),
        (405, "", true),
        // These do not say where the model runs, and no known server gives them.
        (200, "", false),
        (200, "<html></html>", false),
        (501, "", false),
        // llama.cpp while it loads the model, when it does not check text either.
        (503, r#"{"error":{"message":"Loading model"}}"#, false),
    ] {
        let server = Server::new(Mode::Says(status, body));
        let result = send(&[server.entry(true)], WALK, || true).await;
        assert_eq!(result.is_ok(), gets_text, "{status} {body}");
        assert_eq!(server.sentences().len(), usize::from(gets_text));
    }
}

#[tokio::test]
async fn nothing_is_sent_without_permission() {
    let server = Server::new(Mode::Works);
    for (local, asked) in [(true, 0), (true, 1), (false, 0)] {
        let before = lock(&server.requests).len();
        let requests = server.requests.clone();
        let permission = move || lock(&requests).len() < before + asked;
        let error = send(&[server.entry(local)], WALK, permission).await;
        assert!(error.unwrap_err().is::<NotConfirmed>());
        // At most the question where the model runs.
        assert_eq!(lock(&server.requests).len(), before + asked);
    }
    assert!(server.sentences().is_empty());
}

#[tokio::test]
async fn a_local_service_is_hurried_only_with_another_one_behind_it() {
    let server = Server::new(Mode::Slow);
    let entries = [server.entry(true), server.entry(false)];
    let error = send(&entries, WALK, || true).await.unwrap_err();
    assert_eq!(failure_of(&error), Some(Failure::Timeout));
    let alone = send(&entries[..1], WALK, || true);
    assert!(timeout(ANSWER_LIMIT * 2, alone).await.is_err());
}

#[tokio::test]
async fn loading_a_model_sends_no_user_text_and_its_end_is_always_noted() {
    for (mode, stops, problem) in [
        (Mode::Slow, false, None),
        (Mode::SlowToLoad, true, Some(Failure::Server)),
    ] {
        let server = Server::new(mode);
        let entries = [server.entry(true), server.entry(false)];
        let services = AiServices::new(&entries, transport).unwrap();
        services.failed(0, Failure::Timeout);
        wait_for("the load starts", || server.loads() == 1).await;
        if stops {
            services.stop_loads();
        }
        wait_for("the load ends", || {
            let trouble = services.states().remove(0).trouble;
            trouble.map(|trouble| trouble.failure) == problem
                && services.next(None) == Some(usize::from(stops))
        })
        .await;
        assert!(server.sentences().is_empty());
        assert_eq!(server.loads(), 1);
    }
}

type Checker = LlmChecker<GatedTransport<AiTransport>>;

fn checker(entries: &[AiServiceEntry]) -> (Arc<AiServices<AiTransport>>, Checker) {
    let services = AiServices::new(entries, transport).unwrap();
    let config = LlmConfig::default();
    let checker = LlmChecker::new(services.transport(), config, Dialect::American);
    (services, checker)
}

/// One automatic round for `text`.
async fn check(
    checker: &mut Checker,
    text: &str,
    permission: impl SendPermission,
) -> Result<(), Stop> {
    checker.transport_mut().permission = Some(Arc::new(permission));
    let document = Document::new_markdown_default_curated(text);
    let missing = checker.lookup(&document).missing;
    check_missing(checker, &document, missing, |_, _| {}).await
}

fn stopped() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

#[tokio::test]
async fn a_sentence_goes_to_the_next_service_when_the_first_one_fails() {
    // Whether the text reaches the local server, and whether the server is left alone afterwards.
    for (mode, gets_text, pauses) in [
        (Mode::Status(401), false, true),
        (Mode::Status(402), false, true),
        (Mode::Status(429), false, true),
        (Mode::Unknown, false, true),
        (Mode::Remote, false, true),
        (Mode::Slow, true, true),
        (Mode::Unreadable, true, false),
        (Mode::CutOff, true, false),
    ] {
        let (local, cloud) = (Server::new(mode), Server::new(Mode::Works));
        let (_services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
        assert_eq!(check(&mut checker, WALK, || true).await, Ok(()), "{mode:?}");
        assert_eq!(cloud.sentences(), [[WALK]], "{mode:?}");
        assert_eq!(local.sentences().len(), usize::from(gets_text), "{mode:?}");

        local.set(Mode::Status(500));
        let before = lock(&local.requests).len();
        if mode != Mode::Slow {
            check(&mut checker, LUNCH, || true).await.unwrap();
            assert_eq!(lock(&local.requests).len() == before, pauses, "{mode:?}");
            assert_eq!(cloud.sentences(), [[WALK], [LUNCH]], "{mode:?}");
        }
    }
}

#[tokio::test]
async fn cloud_services_follow_each_other() {
    for status in [401, 402, 404, 429, 500] {
        let (first, second) = (Server::new(Mode::Status(status)), Server::new(Mode::Works));
        let (_services, mut checker) = checker(&[first.entry(false), second.entry(false)]);
        assert_eq!(check(&mut checker, WALK, || true).await, Ok(()));
        assert_eq!(first.sentences(), [[WALK]], "{status}");
        assert_eq!(second.sentences(), [[WALK]], "{status}");
    }
}

#[tokio::test]
async fn a_stopped_server_is_skipped() {
    let cloud = Server::new(Mode::Works);
    let mut local = cloud.entry(true);
    local.service_address = stopped();
    let (_services, mut checker) = checker(&[local, cloud.entry(false)]);
    assert_eq!(check(&mut checker, WALK, || true).await, Ok(()));
    assert_eq!(cloud.sentences(), [[WALK]]);
}

#[tokio::test]
async fn with_only_local_services_on_the_cloud_gets_nothing() {
    for mode in [Mode::Status(500), Mode::Unknown, Mode::Remote] {
        let (local, cloud) = (Server::new(mode), Server::new(Mode::Works));
        let mut off = cloud.entry(false);
        off.enabled = false;
        let mut config = Config::new();
        config
            .set_ai_services(vec![off, local.entry(true)])
            .unwrap();
        let (_services, mut checker) = checker(&config.ai_services_in_use());
        for text in [WALK, LUNCH] {
            let result = check(&mut checker, text, || true).await;
            assert_eq!(result, Err(Stop::Failed), "{mode:?}");
        }
        assert!(local.sentences().is_empty(), "{mode:?}");
        assert!(lock(&cloud.requests).is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn when_all_fail_each_got_the_sentence_once() {
    for (mode, stop) in [
        (Mode::Unreadable, Stop::Failed),
        (Mode::Status(401), Stop::KeyFailed),
    ] {
        let servers = [Server::new(mode), Server::new(mode)];
        let entries = servers.each_ref().map(|server| server.entry(false));
        let (services, mut checker) = checker(&entries);
        assert_eq!(check(&mut checker, WALK, || true).await, Err(stop));
        assert!(servers.iter().all(|server| server.sentences() == [[WALK]]));
        assert_eq!(services.all_keys_failed(), stop == Stop::KeyFailed);
    }
}

#[tokio::test]
async fn a_service_that_is_left_out_counts_in_the_result() {
    let (local, cloud) = (Server::new(Mode::SlowToLoad), Server::new(Mode::Works));
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    check(&mut checker, WALK, || true).await.unwrap();
    cloud.set(Mode::Status(401));
    // The model still loads, so a refused cloud key does not end the wait, and nothing more is sent.
    for _ in 0..2 {
        let result = check(&mut checker, LUNCH, || true).await;
        assert_eq!(result, Err(Stop::Interrupted));
    }
    assert_eq!(cloud.sentences(), [[WALK], [LUNCH]]);
    assert_eq!(local.sentences(), [[WALK]]);
    // The load failed with a server error: only a short pause is left.
    services.stop_loads();
    let result = check(&mut checker, LUNCH, || true).await;
    assert_eq!(result, Err(Stop::Interrupted));
}

#[tokio::test]
async fn a_text_that_was_refused_does_not_go_around() {
    let (first, second) = (
        Server::new(Mode::Status(429)),
        Server::new(Mode::Status(429)),
    );
    let (services, mut checker) = checker(&[first.entry(false), second.entry(false)]);
    services.failed(0, Failure::Offline);
    // The first service is left out for now, but the second one already got the text.
    let result = check(&mut checker, WALK, || true).await;
    assert_eq!(result, Err(Stop::Failed));
    assert_eq!(second.sentences(), [[WALK]]);
    assert!(first.sentences().is_empty());
}

#[tokio::test]
async fn an_unreadable_answer_does_not_stop_the_other_sentences() {
    let (local, cloud) = (
        Server::new(Mode::Unreadable),
        Server::new(Mode::Status(401)),
    );
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    services.failed(1, Failure::Credentials);
    let text = format!("{WALK} {LUNCH}");
    let result = check(&mut checker, &text, || true).await;
    assert_eq!(result, Err(Stop::Failed));
    assert_eq!(local.sentences(), [[WALK], [LUNCH]]);
    assert!(cloud.sentences().is_empty());
}

#[tokio::test]
async fn only_sentences_without_an_answer_go_on() {
    let (local, cloud) = (Server::new(Mode::Works), Server::new(Mode::Works));
    let (_services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    let (mode, requests) = (local.mode.clone(), local.requests.clone());
    // The local server fails from its second sentence on.
    let permission = move || {
        let requests = lock(&requests);
        let asked = requests.iter().filter(|(path, _)| path != "/api/show");
        if asked.count() == 1 {
            *lock(&mode) = Mode::Unknown;
        }
        true
    };
    let text = format!("{WALK} {LUNCH} {TRAIN}");
    assert_eq!(check(&mut checker, &text, permission).await, Ok(()));
    assert_eq!(local.sentences(), [[WALK]]);
    assert_eq!(cloud.sentences(), [[LUNCH, TRAIN]]);
}

#[tokio::test]
async fn nothing_goes_on_without_permission() {
    let (local, cloud) = (Server::new(Mode::Unreadable), Server::new(Mode::Works));
    let (_services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    let requests = local.requests.clone();
    // It ends once the local server has the text.
    let permission = move || lock(&requests).len() < 2;
    let result = check(&mut checker, WALK, permission).await;
    assert_eq!(result, Err(Stop::Interrupted));
    assert_eq!(local.sentences(), [[WALK]]);
    assert!(lock(&cloud.requests).is_empty());

    let before = lock(&local.requests).len();
    let result = check(&mut checker, WALK, || false).await;
    assert_eq!(result, Err(Stop::Interrupted));
    assert_eq!(lock(&local.requests).len(), before);
}

#[tokio::test]
async fn a_slow_model_is_loaded_without_user_text_and_used_again() {
    let (local, cloud) = (Server::new(Mode::Slow), Server::new(Mode::Works));
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    check(&mut checker, WALK, || true).await.unwrap();
    wait_for("the model is loaded", || services.next(None) == Some(0)).await;
    assert_eq!(local.loads(), 1);
    assert_eq!(local.sentences(), [[WALK]]);
    local.set(Mode::Works);
    check(&mut checker, LUNCH, || true).await.unwrap();
    assert_eq!(local.sentences(), [[WALK], [LUNCH]]);
    assert_eq!(cloud.sentences(), [[WALK]]);
}

#[tokio::test]
async fn only_a_local_service_gets_single_sentences_and_a_wish_for_json() {
    let text = format!("{WALK} {LUNCH}");
    for local in [true, false] {
        let server = Server::new(Mode::Works);
        let (_services, mut checker) = checker(&[server.entry(local)]);
        assert_eq!(check(&mut checker, &text, || true).await, Ok(()));
        if local {
            assert_eq!(server.sentences(), [[WALK], [LUNCH]]);
            assert_eq!(server.json_only(), [true, true]);
        } else {
            assert_eq!(server.sentences(), [[WALK, LUNCH]]);
            assert_eq!(server.json_only(), [false]);
        }
    }
}

#[tokio::test]
async fn a_server_that_does_not_know_json_only_still_answers() {
    for status in [Some(400), Some(422), Some(500), None] {
        let (local, cloud) = (Server::new(Mode::NoJson(status)), Server::new(Mode::Works));
        let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
        let text = format!("{WALK} {LUNCH} {TRAIN}");
        assert_eq!(check(&mut checker, &text, || true).await, Ok(()));
        // It is asked twice, and then no more.
        assert_eq!(local.json_only(), [true, false, true, false, false]);
        assert!(cloud.sentences().is_empty(), "{status:?}");
        assert_eq!(services.states()[0].trouble, None, "{status:?}");
    }
}

#[tokio::test]
async fn a_slow_server_that_does_not_know_json_only_is_not_asked_for_ever() {
    let (local, cloud) = (Server::new(Mode::Halfway), Server::new(Mode::Works));
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    for sentence in [WALK, LUNCH, TRAIN] {
        check(&mut checker, sentence, || true).await.unwrap();
        wait_for("the model is loaded", || {
            services.retry_now();
            services.next(None) == Some(0)
        })
        .await;
    }
    assert_eq!(local.json_only(), [true, false, true, false, false]);
    assert_eq!(cloud.sentences(), [[WALK], [LUNCH]]);
}

#[tokio::test]
async fn a_request_without_json_needs_a_new_permission() {
    let server = Server::new(Mode::NoJson(Some(400)));
    let requests = server.requests.clone();
    // It ends once the server has the text.
    let permission = move || lock(&requests).len() < 2;
    let (services, mut checker) = checker(&[server.entry(true)]);
    let result = check(&mut checker, WALK, permission).await;
    assert_eq!(result, Err(Stop::Interrupted));
    assert_eq!(server.json_only(), [true]);
    assert_eq!(services.states()[0].trouble, None);
}

#[tokio::test]
async fn a_model_that_moved_gets_no_request_without_json() {
    let server = Server::new(Mode::Moves);
    let error = send(&[server.entry(true)], WALK, || true)
        .await
        .unwrap_err();
    assert_eq!(failure_of(&error), Some(Failure::Elsewhere));
    assert_eq!(server.sentences().len(), 1);
}

#[tokio::test]
async fn a_local_service_alone_goes_on_after_an_unreadable_answer() {
    let server = Server::new(Mode::Unreadable);
    let (_services, mut checker) = checker(&[server.entry(true)]);
    let (mode, requests) = (server.mode.clone(), server.requests.clone());
    let permission = move || {
        let requests = lock(&requests);
        if requests
            .iter()
            .any(|(_, body)| !sentences_of(body).is_empty())
        {
            *lock(&mode) = Mode::Works;
        }
        true
    };
    let text = format!("{WALK} {LUNCH} {TRAIN}");
    let result = check(&mut checker, &text, permission).await;
    assert_eq!(result, Err(Stop::Failed));
    assert_eq!(server.sentences(), [[WALK], [LUNCH], [TRAIN]]);
    let document = Document::new_markdown_default_curated(&text);
    assert_eq!(checker.lookup(&document).missing, [WALK]);
}

#[tokio::test]
async fn a_local_service_alone_that_stops_gets_no_more_sentences() {
    let server = Server::new(Mode::Works);
    let (_services, mut checker) = checker(&[server.entry(true)]);
    let (mode, requests) = (server.mode.clone(), server.requests.clone());
    let permission = move || {
        let requests = lock(&requests);
        if requests
            .iter()
            .any(|(_, body)| !sentences_of(body).is_empty())
        {
            *lock(&mode) = Mode::Status(503);
        }
        true
    };
    let text = format!("{WALK} {LUNCH} {TRAIN}");
    let result = check(&mut checker, &text, permission).await;
    assert_eq!(result, Err(Stop::Failed));
    assert_eq!(server.sentences(), [[WALK]]);
    let document = Document::new_markdown_default_curated(&text);
    assert_eq!(checker.lookup(&document).missing, [LUNCH, TRAIN]);
}

fn rewriter(
    entries: &[AiServiceEntry],
) -> (
    Arc<AiServices<AiTransport>>,
    Rewriter<GatedTransport<AiTransport>>,
) {
    let services = AiServices::new(entries, transport).unwrap();
    let mut transport = services.transport();
    transport.permission = Some(Arc::new(|| true));
    let rewriter = Rewriter::new(transport, LlmConfig::default(), Dialect::American);
    (services, rewriter)
}

#[tokio::test]
async fn a_rewrite_goes_to_the_next_service_when_the_first_one_fails() {
    // Whether the text reaches the local server, and whether the cloud gets it then.
    for (mode, gets_text, goes_on) in [
        (Mode::Status(401), false, true),
        (Mode::Unknown, false, true),
        (Mode::Remote, false, true),
        (Mode::Slow, true, true),
        (Mode::Unreadable, true, true),
        (Mode::Works, true, false),
        (Mode::Unsafe, true, false),
    ] {
        let (local, cloud) = (Server::new(mode), Server::new(Mode::Works));
        let (services, mut rewriter) = rewriter(&[local.entry(true), cloud.entry(false)]);
        let result = rewrite_sentence(&mut rewriter, WALK).await;
        assert_eq!(result.is_err(), mode == Mode::Unsafe, "{mode:?}");
        assert_eq!(local.sentences().len(), usize::from(gets_text), "{mode:?}");
        assert_eq!(cloud.sentences().len(), usize::from(goes_on), "{mode:?}");
        assert_eq!(rewriter.cached(WALK).is_some(), result.is_ok(), "{mode:?}");
        let last = lock(&services.route).last_answer().unwrap().0;
        assert_eq!(last, usize::from(goes_on), "{mode:?}");
        if mode == Mode::Slow {
            wait_for("the model is loaded", || local.loads() == 1).await;
        }
    }
}

#[tokio::test]
async fn a_rewrite_with_only_local_services_does_not_reach_the_cloud() {
    for mode in [Mode::Status(500), Mode::Unknown, Mode::Remote] {
        let (local, cloud) = (Server::new(mode), Server::new(Mode::Works));
        let mut off = cloud.entry(false);
        off.enabled = false;
        let mut config = Config::new();
        config
            .set_ai_services(vec![off, local.entry(true)])
            .unwrap();
        let (_services, mut rewriter) = rewriter(&config.ai_services_in_use());
        let result = rewrite_sentence(&mut rewriter, WALK).await;
        assert_eq!(result, Err(Stop::Failed), "{mode:?}");
        assert!(local.sentences().is_empty(), "{mode:?}");
        assert!(lock(&cloud.requests).is_empty(), "{mode:?}");
    }
}

#[tokio::test]
async fn a_rewrite_waits_for_a_service_that_is_ready_soon() {
    let (local, cloud) = (Server::new(Mode::Works), Server::new(Mode::Works));
    let (services, mut rewriter) = rewriter(&[local.entry(true), cloud.entry(false)]);
    services.failed(0, Failure::Offline);
    services.failed(1, Failure::Offline);
    let result = rewrite_sentence(&mut rewriter, WALK).await;
    assert_eq!(result, Err(Stop::Interrupted));
    assert!(lock(&local.requests).is_empty() && lock(&cloud.requests).is_empty());
}

#[tokio::test]
async fn the_states_say_who_answered_and_what_is_wrong_without_any_text() {
    let (local, cloud) = (Server::new(Mode::Status(402)), Server::new(Mode::Works));
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    let start = milliseconds(std::time::SystemTime::now());
    check(&mut checker, WALK, || true).await.unwrap();
    let states = services.states();
    let trouble = states[0].trouble.as_ref().unwrap();
    assert_eq!(trouble.failure, Failure::Balance);
    assert!(trouble.at >= start && states[1].answered_at.unwrap() >= start);
    assert_eq!((states[0].answered_at, &states[1].trouble), (None, &None));
    assert_eq!(
        (&states[0].id, &states[1].id),
        (&local.address, &cloud.address)
    );
    assert!(!serde_json::to_string(&states).unwrap().contains(WALK));
    // The same states again are no news.
    assert_eq!(services.states(), states);
}

#[tokio::test]
async fn every_sentence_remembers_who_answered() {
    let (local, cloud) = (Server::new(Mode::Unreadable), Server::new(Mode::Works));
    let (services, mut checker) = checker(&[local.entry(true), cloud.entry(false)]);
    check(&mut checker, WALK, || true).await.unwrap();
    local.set(Mode::Works);
    let text = format!("{LUNCH} {WALK}");
    check(&mut checker, &text, || true).await.unwrap();
    let document = Document::new_markdown_default_curated(&text);
    let answers = checker.lookup(&document).services;
    let who: Vec<_> = answers.iter().map(|(_, service)| *service).collect();
    assert_eq!(who, [0, 1]);
    let is_local = |service| services.source(service).map(|source| source.local);
    assert_eq!((is_local(0), is_local(1)), (Some(true), Some(false)));

    let alone = AiServices::new(&[local.entry(true)], transport).unwrap();
    assert_eq!(alone.source(0), None);
}

/// Reads and sends `text` until `done`.
fn use_worker(
    worker: &mut LlmWorker<AiTransport>,
    text: &str,
    services: &[AiServiceEntry],
    key_changes: u64,
    done: impl Fn(&LlmWorker<AiTransport>) -> bool,
) {
    let start = Instant::now();
    while !done(worker) {
        assert!(start.elapsed() < Duration::from_secs(30), "timeout");
        worker.lints(
            LlmCheckRequest {
                text,
                local_debounce: Duration::ZERO,
                services,
                key_changes,
                dialect: Dialect::American,
                dictionary: &MutableDictionary::new(),
            },
            &IgnoredLints::new(),
        );
        worker.send(|| true);
        sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_lint_belongs_to_the_service_that_answered_for_its_sentence() {
    let (local, cloud) = (Server::new(Mode::Unreadable), Server::new(Mode::Works));
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = LlmWorker::new(transport);
    use_worker(&mut worker, WALK, &both, 0, |_| {
        cloud.sentences().len() == 1
    });
    local.set(Mode::Works);
    let text = format!("{WALK} {LUNCH}");
    let lint = |start| harper_core::linting::Lint {
        span: harper_core::Span::new(start, start + 2),
        ..Default::default()
    };
    let is_local = |worker: &LlmWorker<AiTransport>, start| {
        let source = worker.source_of(&text, &lint(start));
        source.map(|source| source.local)
    };
    let second = WALK.len() + 1;
    use_worker(&mut worker, &text, &both, 0, |worker| {
        is_local(worker, second).is_some()
    });
    assert_eq!(is_local(&worker, 0), Some(false));
    assert_eq!(is_local(&worker, second), Some(true));
    assert_eq!(worker.source_of(WALK, &lint(0)), None);
}

#[test]
fn a_service_turned_off_during_a_request_gets_nothing() {
    let (local, cloud) = (Server::new(Mode::Slow), Server::new(Mode::Works));
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = LlmWorker::new(transport);
    use_worker(&mut worker, WALK, &both, 0, |_| {
        !local.sentences().is_empty()
    });
    use_worker(&mut worker, WALK, &both[..1], 0, |_| {
        local.sentences().len() == 2
    });
    sleep(ANSWER_LIMIT * 2);
    assert!(lock(&cloud.requests).is_empty());
}

#[test]
fn a_text_that_is_not_read_again_does_not_go_to_another_service() {
    let (local, cloud) = (Server::new(Mode::Slow), Server::new(Mode::Works));
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = LlmWorker::new(transport);
    use_worker(&mut worker, WALK, &both, 0, |_| {
        !local.sentences().is_empty()
    });
    // The event loop is stuck, so it cannot know whether the user went to another app.
    sleep(ANSWER_LIMIT + Duration::from_secs(3));
    assert!(lock(&cloud.requests).is_empty());
    use_worker(&mut worker, WALK, &both, 0, |_| {
        cloud.sentences() == [[WALK]]
    });
    assert!(!worker.failed(WALK));
}

/// A worker whose local service checked `WALK` and then got it again for its versions.
fn worker_with_a_slow_rewrite(local: &Server, both: &[AiServiceEntry]) -> LlmWorker<AiTransport> {
    let mut worker = LlmWorker::new(transport);
    use_worker(&mut worker, WALK, both, 0, |_| local.sentences().len() == 1);
    use_strip(&mut worker, both, 0, |worker, _| {
        // The check has its answer.
        let checked = worker.rewrite(WALK, 3).is_some();
        if checked {
            local.set(Mode::Slow);
        }
        checked
    });
    use_strip(&mut worker, both, 0, |_, _| local.sentences().len() == 2);
    worker
}

/// Like [`use_worker`] for `WALK` with an open strip, whose state `done` also gets.
fn use_strip(
    worker: &mut LlmWorker<AiTransport>,
    services: &[AiServiceEntry],
    key_changes: u64,
    mut done: impl FnMut(&mut LlmWorker<AiTransport>, Option<RewriteState>) -> bool,
) {
    let start = Instant::now();
    loop {
        assert!(start.elapsed() < Duration::from_secs(30), "timeout");
        let reads = std::cell::Cell::new(0);
        use_worker(worker, WALK, services, key_changes, |_| {
            reads.replace(reads.get() + 1) == 1
        });
        let state = worker.rewrite(WALK, 3).map(|view| view.state);
        if done(worker, state) {
            return;
        }
        worker.send(|| true);
    }
}

#[test]
fn a_rewrite_goes_on_only_while_the_strip_still_wants_it() {
    let (local, cloud) = (Server::new(Mode::Works), Server::new(Mode::Works));
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = worker_with_a_slow_rewrite(&local, &both);
    // The text is read, but not the cursor.
    let start = Instant::now();
    use_worker(&mut worker, WALK, &both, 0, |_| {
        start.elapsed() > ANSWER_LIMIT + Duration::from_secs(3)
    });
    assert!(lock(&cloud.requests).is_empty());
    use_strip(&mut worker, &both, 0, |_, state| {
        state == Some(RewriteState::Natural)
    });
    assert_eq!(cloud.sentences(), [[WALK]]);
}

#[test]
fn a_rewrite_that_was_given_up_does_not_go_on() {
    for give_up in [LlmWorker::cancel_rewrite, LlmWorker::cancel] {
        let (local, cloud) = (Server::new(Mode::Works), Server::new(Mode::Works));
        let both = [local.entry(true), cloud.entry(false)];
        let mut worker = worker_with_a_slow_rewrite(&local, &both);
        give_up(&mut worker);
        sleep(ANSWER_LIMIT * 2);
        assert!(lock(&cloud.requests).is_empty());
    }
}

#[test]
fn the_strip_waits_while_no_service_is_ready() {
    let (local, cloud) = (Server::new(Mode::Works), Server::new(Mode::Status(401)));
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = worker_with_a_slow_rewrite(&local, &both);
    local.set(Mode::SlowToLoad);
    use_strip(&mut worker, &both, 0, |_, state| {
        state == Some(RewriteState::Failed)
    });
    assert_eq!(cloud.sentences().len(), 1);
    worker.retry_rewrite();
    use_strip(&mut worker, &both, 0, |_, _| cloud.sentences().len() == 2);
    // The model still loads, so nothing more is sent.
    let start = Instant::now();
    use_strip(&mut worker, &both, 0, |_, state| {
        assert_eq!(state, Some(RewriteState::Waiting));
        start.elapsed() > Duration::from_secs(1)
    });
    assert_eq!((local.sentences().len(), cloud.sentences().len()), (2, 2));
    cloud.set(Mode::Works);
    use_strip(&mut worker, &both, 1, |_, state| {
        state == Some(RewriteState::Natural)
    });
    assert_eq!((local.sentences().len(), cloud.sentences().len()), (2, 3));
}

#[test]
fn a_new_key_is_used_at_once() {
    let (local, cloud) = (
        Server::new(Mode::Status(500)),
        Server::new(Mode::Status(401)),
    );
    let both = [local.entry(true), cloud.entry(false)];
    let mut worker = LlmWorker::new(transport);
    use_worker(&mut worker, WALK, &both, 0, |worker| worker.failed(WALK));
    assert_eq!(cloud.sentences(), [[WALK]]);
    cloud.set(Mode::Works);
    // After any change of the settings, the old troubles say nothing.
    let troubles = |services: &[AiServiceEntry], key_changes| {
        let states = worker.service_states(services, key_changes);
        states
            .iter()
            .filter(|state| state.trouble.is_some())
            .count()
    };
    assert_eq!(troubles(&both, 0), 2);
    assert_eq!((troubles(&both, 1), troubles(&both[..1], 0)), (0, 0));
    // Without a new key, the next text waits for the local service.
    let start = Instant::now();
    use_worker(&mut worker, LUNCH, &both, 0, |_| {
        start.elapsed() > Duration::from_secs(2)
    });
    assert_eq!(cloud.sentences(), [[WALK]]);
    use_worker(&mut worker, TRAIN, &both, 1, |_| {
        cloud.sentences().len() == 2
    });
}

/// A keychain without keys that the user can lock.
struct Lockable(Arc<AtomicBool>);

impl KeyStore for Lockable {
    fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
        if self.0.load(Ordering::SeqCst) {
            Err(StoreError::Unavailable)
        } else {
            Ok(None)
        }
    }
    fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
        unreachable!()
    }
    fn delete(&self, _: &Service) -> Result<(), StoreError> {
        unreachable!()
    }
}

#[test]
fn a_new_key_ends_the_pause_after_a_locked_keychain() {
    let server = Server::new(Mode::Works);
    let mut entry = server.entry(false);
    let locked = Arc::new(AtomicBool::new(true));
    let pause = Duration::from_secs(600);
    let keys = Arc::new(PausingKeyStore::new(Lockable(locked.clone()), pause));
    let store = keys.clone();
    let mut worker = LlmWorker::new(move |entry| transport_to(entry, store.clone()));
    use_worker(&mut worker, WALK, &[entry.clone()], 0, |_| {
        locked.store(false, Ordering::SeqCst);
        let paused = keys.read(&server.entry(false).service().unwrap()).is_err();
        locked.store(!paused, Ordering::SeqCst);
        paused
    });
    assert!(lock(&server.requests).is_empty());
    // The key and another setting change together.
    entry.model = "other".to_owned();
    use_worker(&mut worker, WALK, &[entry], 1, |_| {
        !server.sentences().is_empty()
    });
}
