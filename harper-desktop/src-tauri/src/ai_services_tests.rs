//! Real clients against fake services on this computer. A cloud service is one that `runs_elsewhere`.

use super::*;
use crate::ai_route::ANSWER_LIMIT;
use crate::config::{AiProvider, Config};
use crate::llm_worker::AiTransport;
use harper_ai_client::{AiClient, ApiKey, KeyStore, Service, StoreError};
use harper_core::Dialect;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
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
    /// Answers only the request that loads the model.
    Slow,
    SlowToLoad,
    /// Ollama says that the model is on another server.
    Remote,
    /// Fails when asked where the model runs.
    Unknown,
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

    fn loads(&self) -> usize {
        let requests = lock(&self.requests);
        requests.iter().filter(|(_, body)| is_load(body)).count()
    }
}

fn is_load(body: &Value) -> bool {
    body["max_tokens"] == 1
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
    mode: &StdMutex<Mode>,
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
    lock(requests).push((path, body));
    let mode = *lock(mode);
    let content = |text: &str| json!({"choices": [{"message": {"content": text}}]}).to_string();
    let (status, body) = match mode {
        Mode::Status(status) => (status, "{}".to_owned()),
        Mode::Unknown if asks_where => (500, "{}".to_owned()),
        Mode::Remote if asks_where => (200, r#"{"remote_host":"https://a.example"}"#.to_owned()),
        _ if asks_where => (404, "{}".to_owned()),
        Mode::Slow if load => (200, content("Hi")),
        Mode::Slow | Mode::SlowToLoad => {
            // Ends when the client gives up.
            let _ = stream.read(&mut buffer);
            return None;
        }
        Mode::Unreadable => (200, content("Sorry?")),
        Mode::CutOff => (200, content(r#"{"fixes":[{"id":1,"te"#)),
        _ => (200, content(r#"{"fixes":[]}"#)),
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
    let client = AiClient::new(entry.service()?, entry.model.clone(), Arc::new(NoKeys));
    Some(AiTransport(client.key_optional()))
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
        (Mode::Slow, false, Failure::Timeout),
        (Mode::SlowToLoad, true, Failure::Server),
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
            let route = lock(&services.route);
            route.problem(0) == Some(problem)
                && (stops || route.next(None, Instant::now()) == Some(0))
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
