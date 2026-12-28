//! Real clients against fake services on this computer. A cloud service is one that `runs_elsewhere`.

use super::*;
use crate::ai_route::ANSWER_LIMIT;
use crate::config::AiProvider;
use crate::llm_worker::AiTransport;
use harper_ai_client::{AiClient, ApiKey, KeyStore, Service, StoreError};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};

const WALK: &str = "They walk to the office.";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Works,
    Status(u16),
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
    [WALK]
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
