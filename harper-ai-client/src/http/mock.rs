use super::*;

use crate::tests::Memory;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};

const PROVIDERS: [Provider; 2] = [Provider::Anthropic, Provider::OpenAiCompatible];

async fn mock(
    provider: Provider,
    status: u16,
    body: Value,
) -> (AiClient, oneshot::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let service = Service::new(
        provider,
        &format!("http://{}", listener.local_addr().unwrap()),
    )
    .unwrap();
    let store = Arc::new(Memory::default());
    store
        .write(&service, &ApiKey::new("fixture").unwrap())
        .unwrap();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = Vec::new();
        loop {
            if socket.read_buf(&mut bytes).await.unwrap() == 0 {
                return;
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
                    break;
                }
            }
        }
        let _ = tx.send(String::from_utf8(bytes).unwrap());
        if status == 0 {
            let _ = socket.read_u8().await;
            return;
        }
        let body = body.to_string();
        let response = format!(
            "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
    });
    (AiClient::new(service, DEFAULT_MODEL, store), rx)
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
            "model":"claude-haiku-5-5","max_tokens":4096,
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
                    kind: Failure::Request,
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
            Failure::RateLimit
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
