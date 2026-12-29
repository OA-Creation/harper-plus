use super::*;

use crate::tests::Memory;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::JoinHandle,
};

const PROVIDERS: [Provider; 2] = [Provider::Anthropic, Provider::OpenAiCompatible];

async fn listen(provider: Provider) -> (TcpListener, Service) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    (listener, Service::new(provider, &address).unwrap())
}

fn client(service: Service) -> AiClient {
    let store = Arc::new(Memory::default());
    store
        .write(&service, &ApiKey::new("fixture").unwrap())
        .unwrap();
    AiClient::new(service, DEFAULT_MODEL, store)
}

async fn read_request(socket: &mut TcpStream) -> Option<String> {
    let mut bytes = Vec::new();
    loop {
        if socket.read_buf(&mut bytes).await.unwrap() == 0 {
            return None;
        }
        let request = String::from_utf8_lossy(&bytes);
        if let Some((headers, payload)) = request.split_once("\r\n\r\n") {
            let size = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")?
                        .parse::<usize>()
                        .ok()
                })
                .unwrap_or(0);
            if payload.len() >= size {
                return Some(String::from_utf8(bytes).unwrap());
            }
        }
    }
}

async fn reply(socket: &mut TcpStream, status: u16, body: &Value) {
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
}

async fn mock(
    provider: Provider,
    status: u16,
    body: Value,
) -> (AiClient, oneshot::Receiver<String>) {
    let (listener, service) = listen(provider).await;
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let Some(request) = read_request(&mut socket).await else {
            return;
        };
        let _ = tx.send(request);
        if status == 0 {
            let _ = socket.read_u8().await;
            return;
        }
        reply(&mut socket, status, &body).await;
    });
    (client(service), rx)
}

/// Answers one request after another, then returns the requests.
async fn mock_all(
    provider: Provider,
    answers: Vec<(u16, Value)>,
) -> (AiClient, JoinHandle<Vec<String>>) {
    let (listener, service) = listen(provider).await;
    let requests = tokio::spawn(async move {
        let mut requests = Vec::new();
        for (status, body) in answers {
            let (mut socket, _) = listener.accept().await.unwrap();
            requests.push(read_request(&mut socket).await.unwrap());
            reply(&mut socket, status, &body).await;
        }
        requests
    });
    (client(service), requests)
}

fn payload(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn messages() {
    let (client,rx)=mock(Provider::Anthropic,200,json!({"content":[{"type":"text","text":"a"},{"type":"thinking","text":"hidden"},{"type":"text","text":"b"}]})).await;
    assert_eq!(client.complete("stable", "sentence").await.unwrap(), "ab");
    let request = rx.await.unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /v1/messages "));
    assert!(headers.contains("x-api-key: fixture"));
    assert!(headers.contains("anthropic-version: 2023-06-01"));
    assert!(!headers.contains("authorization:"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({
            "model":"claude-haiku-5-5","max_tokens":8192,
            "system":[{"type":"text","text":"stable","cache_control":{"type":"ephemeral"}}],
            "messages":[{"role":"user","content":"sentence"}]
        })
    );
}

#[tokio::test]
async fn chat() {
    let (client, rx) = mock(
        Provider::OpenAiCompatible,
        200,
        json!({"choices":[{"message":{"content":"result"}}]}),
    )
    .await;
    assert_eq!(
        client.complete("stable", "sentence").await.unwrap(),
        "result"
    );
    let request = rx.await.unwrap();
    let (headers, body) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions "));
    assert!(headers.contains("authorization: Bearer fixture"));
    assert!(!headers.contains("x-api-key:"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({
            "model":DEFAULT_MODEL,
            "messages":[{"role":"system","content":"stable"},{"role":"user","content":"sentence"}]
        })
    );
}

#[tokio::test]
async fn json_is_given_up_only_when_it_fails_again_and_again() {
    let refused = || (400, json!({"error": "unknown field"}));
    let ok = || (200, json!({"choices":[{"message":{"content":"result"}}]}));
    let answers = vec![
        refused(),
        ok(),
        ok(),
        refused(),
        ok(),
        refused(),
        ok(),
        ok(),
    ];
    let (client, requests) = mock_all(Provider::OpenAiCompatible, answers).await;
    let mut client = client.ask_for_json();
    client.model = "gives-up-json".to_owned();
    for works in [false, true, false, false] {
        assert!(client.asks_for_json().await);
        assert_eq!(client.complete("s", "u").await.is_ok(), works);
        if !works {
            client.complete_without_json("s", "u").await.unwrap();
        }
    }
    assert!(!client.asks_for_json().await);
    client.complete("s", "u").await.unwrap();
    let requests = requests.await.unwrap();
    let formats = requests
        .iter()
        .map(|request| payload(request)["response_format"].clone());
    let json = json!({
        "type": "json_schema",
        "json_schema": {
            "name": "answer",
            "schema": {"type": "object", "additionalProperties": true}
        }
    });
    let expected = [true, false, true, true, false, true, false, false]
        .map(|asked| if asked { json.clone() } else { Value::Null });
    assert_eq!(formats.collect::<Vec<_>>(), expected);
}

#[tokio::test]
async fn a_failure_without_json_does_not_blame_it() {
    let answers = vec![(500, Value::Null); 2];
    let (client, _) = mock_all(Provider::OpenAiCompatible, answers).await;
    let mut client = client.ask_for_json();
    client.model = "is-down".to_owned();
    for _ in 0..2 {
        client.complete_without_json("s", "u").await.unwrap_err();
    }
    assert!(client.asks_for_json().await);
    let service = Service::new(Provider::Anthropic, "http://localhost:1234").unwrap();
    assert!(!self::client(service).ask_for_json().asks_for_json().await);
}

#[test]
fn versioned_endpoints() {
    for base in ["https://example.org/api/v4", "https://example.org/v1"] {
        for suffix in ["/", "/chat/completions", "/responses"] {
            let service =
                Service::new(Provider::OpenAiCompatible, &format!("{base}{suffix}")).unwrap();
            assert_eq!(
                service.endpoint("chat/completions"),
                format!("{base}/chat/completions")
            );
        }
    }
}

#[tokio::test]
async fn failures_are_private() {
    for provider in PROVIDERS {
        for (status, kind) in [
            (200, Failure::Response),
            (401, Failure::Credentials),
            (402, Failure::Balance),
            (404, Failure::NotFound),
            (400, Failure::Request),
            (429, Failure::RateLimit),
            (503, Failure::Server),
            (307, Failure::Request),
        ] {
            let (client, _) = mock(
                provider,
                status,
                json!({"error":"private sentence fixture"}),
            )
            .await;
            let error = client.complete("stable", "sentence").await.unwrap_err();
            assert_eq!(error, Error { provider, kind });
            let display = format!("{error} {error:?}");
            assert!(
                !display.contains("private")
                    && !display.contains("sentence")
                    && !display.contains("fixture")
            );
        }
    }
}

#[tokio::test]
async fn timeout_and_cancel() {
    for provider in PROVIDERS {
        let (mut client, _) = mock(provider, 0, Value::Null).await;
        client.timeout = Duration::from_millis(100);
        assert_eq!(
            client.complete("s", "u").await.unwrap_err().kind,
            Failure::Timeout
        );

        let (client, rx) = mock(provider, 0, Value::Null).await;
        let task = tokio::spawn(async move { client.complete("s", "u").await });
        tokio::time::timeout(Duration::from_secs(5), rx)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
}

#[tokio::test]
async fn a_short_limit_is_only_for_answers() {
    for provider in PROVIDERS {
        let (client, _) = mock(provider, 0, Value::Null).await;
        let client = client.answer_within(Duration::from_millis(100));
        let error = client.complete("s", "u").await.unwrap_err();
        assert_eq!(error.kind, Failure::Timeout);

        let (listener, service) = listen(provider).await;
        let loading = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let request = read_request(&mut socket).await.unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            reply(&mut socket, 200, &json!({})).await;
            request
        });
        let client = self::client(service).answer_within(Duration::from_millis(100));
        // An answer does not wait for the model to load, and does not stop the loading.
        let (loaded, answer) = tokio::join!(client.load_model(), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            client.complete("s", "u").await
        });
        loaded.unwrap();
        assert_eq!(answer.unwrap_err().kind, Failure::Timeout);
        let body = payload(&loading.await.unwrap());
        assert_eq!(
            body,
            json!({
                "model": DEFAULT_MODEL, "max_tokens": 1,
                "messages": [{"role": "user", "content": "Hi"}]
            })
        );
    }
}

#[tokio::test]
async fn a_limit_says_how_long_it_lasts() {
    let (client, _) = mock(Provider::OpenAiCompatible, 429, json!({})).await;
    assert_eq!(client.limited_for(), None);
    client.complete("s", "u").await.unwrap_err();
    let left = client.limited_for().unwrap();
    assert!(left <= Duration::from_secs(2) && left > Duration::from_secs(1));
}

#[tokio::test]
async fn a_model_on_another_server_is_noticed() {
    for (answer, elsewhere) in [
        (json!({"remote_host": "https://cloud.example"}), true),
        (json!({"remote_model": "writer"}), true),
        (json!({"remote_host": {"name": "cloud.example"}}), true),
        (
            json!({"remote_host": "", "remote_model": null, "details": {}}),
            false,
        ),
    ] {
        let (mut client, rx) = mock(Provider::OpenAiCompatible, 200, answer).await;
        client.model = "writer".to_owned();
        assert_eq!(client.runs_elsewhere().await, Ok(elsewhere));
        assert!(rx.await.unwrap().starts_with("POST /api/show "));
    }
    for status in [400, 404] {
        let (client, _) = mock(Provider::OpenAiCompatible, status, json!({})).await;
        assert_eq!(client.runs_elsewhere().await, Ok(false));
    }
    let too_long = json!("x".repeat(3_000_000));
    let (client, _) = mock(Provider::OpenAiCompatible, 200, too_long).await;
    let error = client.runs_elsewhere().await.unwrap_err();
    assert_eq!(error.kind, Failure::Response);
    let (client, _) = mock(Provider::OpenAiCompatible, 429, json!({})).await;
    client.complete("s", "u").await.unwrap_err();
    let error = client.runs_elsewhere().await.unwrap_err();
    assert_eq!(error.kind, Failure::Paused);

    let service = Service::new(Provider::OpenAiCompatible, "http://127.0.0.1:1").unwrap();
    let mut client = self::client(service);
    client.model = "writer".to_owned();
    let error = client.runs_elsewhere().await.unwrap_err();
    assert_eq!(error.kind, Failure::Offline);
    client.model = "writer:cloud".to_owned();
    assert_eq!(client.runs_elsewhere().await, Ok(true));
}

#[test]
fn a_local_model_gets_more_time() {
    for (address, low, high) in [
        ("http://localhost:11434", 180, 180),
        ("https://example.org", 60, 120),
    ] {
        for (level, seconds) in [("low", low), ("high", high)] {
            let service = Service::new(Provider::OpenAiCompatible, address).unwrap();
            let client = client(service).with_level(Some(level.to_owned()));
            assert_eq!(client.timeout, Duration::from_secs(seconds), "{address}");
        }
    }
}

#[tokio::test]
async fn a_stopped_local_server_is_offline() {
    let (listener, service) = listen(Provider::OpenAiCompatible).await;
    drop(listener);
    let mut client = client(service).key_optional();
    client.keys = Arc::new(Memory::default());
    let error = client.complete("s", "u").await.unwrap_err();
    assert_eq!(error.kind, Failure::Offline);
}

#[tokio::test]
async fn lists_are_advisory() {
    for provider in PROVIDERS {
        for (status, body, expected) in [
            (
                200,
                json!({"data":[{"id":"CLAUDE-haiku-5-5-20261030"}]}),
                ModelCheck::Offered,
            ),
            (
                200,
                json!({"models":[{"name":"models/claude-haiku-5-5-2026-12-01"}]}),
                ModelCheck::Offered,
            ),
            (200, json!({"data":[{"id":"other"}]}), ModelCheck::Unlisted),
            (
                404,
                Value::Null,
                ModelCheck::Unavailable(Error {
                    provider,
                    kind: Failure::NotFound,
                }),
            ),
        ] {
            let (client, rx) = mock(provider, status, body).await;
            assert_eq!(client.check_model().await, expected);
            assert!(rx.await.unwrap().starts_with("GET /v1/models "));
        }
    }
}

#[tokio::test]
async fn usage_and_backoff_are_scoped_to_service_and_model() {
    for provider in PROVIDERS {
        let (client, _) = mock(provider, 429, Value::Null).await;
        assert_eq!(
            client.complete("s", "u").await.unwrap_err().kind,
            Failure::RateLimit
        );
        let another = AiClient::new(client.service.clone(), DEFAULT_MODEL, client.keys.clone());
        assert_eq!(
            another.complete("s", "u").await.unwrap_err().kind,
            Failure::Paused
        );
        let other = AiClient::new(
            client.service.clone(),
            "different",
            Arc::new(Memory::default()),
        );
        assert_eq!(
            other.complete("s", "u").await.unwrap_err().kind,
            Failure::Credentials
        );
        let (ok, _) = mock(
            provider,
            200,
            json!({
                "content":[{"type":"text","text":"a"}],"choices":[{"message":{"content":"a"}}],
                "usage":{"input_tokens":4,"output_tokens":5}
            }),
        )
        .await;
        assert_eq!(ok.complete("s", "u").await.unwrap(), "a");
        assert_eq!(ok.usage().await.input, 4);
        assert_eq!(client.usage().await, Usage::default());
    }
}

fn answer() -> Value {
    json!({"content":[{"type":"text","text":"a"}],"choices":[{"message":{"content":"a"}}]})
}

#[tokio::test]
async fn levels_are_sent_in_the_form_of_the_service() {
    for (provider, level, field, expected) in [
        (
            Provider::Anthropic,
            LEVEL_OFF,
            "thinking",
            json!({"type":"disabled"}),
        ),
        (
            Provider::Anthropic,
            "low",
            "output_config",
            json!({"effort":"low"}),
        ),
        (
            Provider::OpenAiCompatible,
            LEVEL_OFF,
            "reasoning_effort",
            json!("none"),
        ),
        (
            Provider::OpenAiCompatible,
            LEVEL_ON,
            "reasoning_effort",
            json!("medium"),
        ),
        (
            Provider::OpenAiCompatible,
            "xhigh",
            "reasoning_effort",
            json!("xhigh"),
        ),
    ] {
        let (client, rx) = mock(provider, 200, answer()).await;
        let client = client.with_level(Some(level.to_owned()));
        assert_eq!(client.complete("s", "u").await.unwrap(), "a");
        assert_eq!(payload(&rx.await.unwrap())[field], expected);
        assert!(!client.level_rejected().await);
    }
}

#[tokio::test]
async fn a_rejected_level_is_dropped_and_not_sent_again() {
    for (provider, error, field) in [
        (
            Provider::Anthropic,
            "output_config.effort: unsupported",
            "output_config",
        ),
        (
            Provider::OpenAiCompatible,
            "Unsupported value: reasoning_effort",
            "reasoning_effort",
        ),
    ] {
        let answers = vec![
            (400, json!({ "error": error })),
            (200, answer()),
            (200, answer()),
        ];
        let (client, requests) = mock_all(provider, answers).await;
        let client = client.with_level(Some("low".to_owned()));
        for _ in 0..2 {
            assert_eq!(client.complete("s", "u").await.unwrap(), "a");
        }
        assert!(client.level_rejected().await);
        let sent: Vec<_> = requests
            .await
            .unwrap()
            .iter()
            .map(|request| payload(request).get(field).is_some())
            .collect();
        assert_eq!(sent, [true, false, false]);
    }
}

#[tokio::test]
async fn every_rejected_level_is_remembered() {
    let refused = || (400, json!({"error":{"param":"reasoning_effort"}}));
    let ok = || (200, answer());
    let answers = vec![refused(), ok(), refused(), ok(), ok()];
    let (mut client, requests) = mock_all(Provider::OpenAiCompatible, answers).await;
    for level in ["low", "high", "low"] {
        client = client.with_level(Some(level.to_owned()));
        client.complete("s", "u").await.unwrap();
    }
    let sent: Vec<_> = requests
        .await
        .unwrap()
        .iter()
        .map(|request| payload(request)["reasoning_effort"].clone())
        .collect();
    assert_eq!(
        sent,
        [
            json!("low"),
            Value::Null,
            json!("high"),
            Value::Null,
            Value::Null
        ]
    );
}

#[tokio::test]
async fn each_client_times_its_own_requests() {
    let (listener, service) = listen(Provider::Anthropic).await;
    let (first, second) = (client(service.clone()), client(service));
    tokio::spawn(async move {
        for delay in [300, 0] {
            let (mut socket, _) = listener.accept().await.unwrap();
            read_request(&mut socket).await.unwrap();
            tokio::time::sleep(Duration::from_millis(delay)).await;
            reply(&mut socket, 200, &answer()).await;
        }
    });
    let (slow, fast) = tokio::join!(first.complete("s", "u"), second.complete("s", "u"));
    assert!(slow.is_ok() && fast.is_ok());
    assert!(first.request_time() >= Duration::from_millis(300));
    assert!(second.request_time() < Duration::from_millis(300));
}

#[tokio::test]
async fn other_errors_keep_the_level() {
    let (client, requests) = mock_all(
        Provider::Anthropic,
        vec![(400, json!({"error":"unknown model"}))],
    )
    .await;
    let client = client.with_level(Some("low".to_owned()));
    let error = client.complete("s", "u").await.unwrap_err();
    assert_eq!(error.kind, Failure::Request);
    assert!(!client.level_rejected().await);
    assert_eq!(requests.await.unwrap().len(), 1);
}

#[tokio::test]
async fn model_lists() {
    for (provider, path) in [
        (Provider::Anthropic, "GET /v1/models?limit=1000 "),
        (Provider::OpenAiCompatible, "GET /v1/models "),
    ] {
        let (client, rx) = mock(provider, 200, json!({"data":[{"id":"a"},{"id":"b"}]})).await;
        let models = client.list_models().await.unwrap();
        assert_eq!(models.len(), 2);
        assert!(rx.await.unwrap().starts_with(path));
        for (status, body, kind) in [
            (200, json!({"data":[]}), Failure::Response),
            (404, Value::Null, Failure::NotFound),
            (401, Value::Null, Failure::Credentials),
        ] {
            let (client, _) = mock(provider, status, body).await;
            assert_eq!(client.list_models().await.unwrap_err().kind, kind);
        }
    }
}

#[tokio::test]
async fn a_local_server_can_work_without_a_key() {
    let answers = vec![
        (404, Value::Null),
        (
            200,
            json!({"models":[{"key":DEFAULT_MODEL,"capabilities":{"reasoning":{"allowed_options":["off","on"]}}}]}),
        ),
    ];
    let (mut client, requests) = mock_all(Provider::OpenAiCompatible, answers).await;
    client.keys = Arc::new(Memory::default());
    client.service.base.push_str("/v1");
    let error = client.complete("s", "u").await.unwrap_err();
    assert_eq!(error.kind, Failure::Credentials);
    let mut client = client.key_optional();
    assert_eq!(client.local_levels().await.unwrap(), [LEVEL_OFF, LEVEL_ON]);
    let requests = requests.await.unwrap();
    assert!(requests[0].starts_with("POST /api/show "));
    assert!(requests[1].starts_with("GET /api/v1/models "));
    assert!(requests.iter().all(|r| !r.contains("authorization:")));

    let remote = Service::new(Provider::OpenAiCompatible, "https://example.org").unwrap();
    client.service = remote;
    client = client.key_optional();
    assert_eq!(client.local_levels().await, None);
    let error = client.complete("s", "u").await.unwrap_err();
    assert_eq!(error.kind, Failure::Credentials);
}

#[test]
fn a_local_server_is_not_reached_through_a_proxy() {
    let test = "http::mock::a_local_server_can_work_without_a_key";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact"])
        .env("http_proxy", "http://127.0.0.1:1")
        .env_remove("no_proxy")
        .env_remove("NO_PROXY")
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&output.stdout);
    assert!(output.contains("1 passed"), "{output}");
}

#[tokio::test]
async fn redirects_are_not_followed() {
    for provider in PROVIDERS {
        for status in [307, 308] {
            let (listener, service) = listen(provider).await;
            let (other, target) = listen(provider).await;
            tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                read_request(&mut socket).await.unwrap();
                let response = format!(
                    "HTTP/1.1 {status} Mock\r\nLocation: {}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    target.base
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let client = client(service);
            tokio::select! {
                result = client.complete("s", "u") => {
                    assert_eq!(result.unwrap_err().kind, Failure::Request);
                }
                _ = other.accept() => panic!("followed a redirect"),
            }
        }
    }
}
