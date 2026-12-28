//! Commands for choosing an AI service, a model and a thinking level in the settings window.
//!
//! They name the service they are about, because the window shows services before they are saved.

use crate::commands::ai_service_at;
use crate::config::AiProvider;
use crate::llm_worker::platform_key_store;
use harper_ai_client::{AiClient, Failure, KeyStore, Service, Transport};
use harper_core::Dialect;
use harper_llm::{LlmChecker, LlmConfig, LlmTransport};
use std::sync::Arc;

const SAMPLE: &str = "She go to school every day.";

/// Why a service could not be used. The window has its own words for each reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum AiFailure {
    Address,
    Credentials,
    Permission,
    Request,
    RateLimit,
    Offline,
    Timeout,
    Response,
    Server,
}

impl From<Failure> for AiFailure {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Credentials => Self::Credentials,
            Failure::Permission => Self::Permission,
            Failure::Request | Failure::NotFound | Failure::Elsewhere => Self::Request,
            Failure::RateLimit | Failure::Balance | Failure::Paused => Self::RateLimit,
            Failure::Offline => Self::Offline,
            Failure::Timeout => Self::Timeout,
            Failure::Response => Self::Response,
            Failure::Server => Self::Server,
        }
    }
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct AiModel {
    id: String,
    name: Option<String>,
    levels: Option<Vec<String>>,
}

#[derive(Debug, serde::Serialize)]
pub struct AiTestResult {
    milliseconds: u64,
    level_rejected: bool,
}

fn service(provider: AiProvider, service_address: &str) -> Result<Service, AiFailure> {
    ai_service_at(provider, service_address).map_err(|_| AiFailure::Address)
}

fn keys() -> Result<Arc<dyn KeyStore>, AiFailure> {
    platform_key_store().ok_or(AiFailure::Credentials)
}

/// Lists the models of a service. Sends no text.
#[tauri::command]
pub async fn list_ai_models(
    provider: AiProvider,
    service_address: String,
) -> Result<Vec<AiModel>, AiFailure> {
    list_models(service(provider, &service_address)?, keys()?).await
}

/// The thinking levels of a model on this computer, or `None` if they are unknown.
#[tauri::command]
pub async fn get_local_ai_levels(
    provider: AiProvider,
    service_address: String,
    model: String,
) -> Result<Option<Vec<String>>, AiFailure> {
    let client = AiClient::new(service(provider, &service_address)?, model, keys()?);
    Ok(client.key_optional().local_levels().await)
}

/// Checks one sample sentence the way Harper checks the user's text, which it never sends here.
#[tauri::command]
pub async fn test_ai_model(
    provider: AiProvider,
    service_address: String,
    model: String,
    level: Option<String>,
) -> Result<AiTestResult, AiFailure> {
    test_model(service(provider, &service_address)?, model, level, keys()?).await
}

async fn list_models(service: Service, keys: Arc<dyn KeyStore>) -> Result<Vec<AiModel>, AiFailure> {
    let models = AiClient::new(service, "", keys)
        .key_optional()
        .list_models()
        .await
        .map_err(|error| error.kind)?;
    Ok(models
        .into_iter()
        .map(|model| AiModel {
            id: model.id,
            name: model.name,
            levels: model.levels,
        })
        .collect())
}

struct TestTransport<'a>(&'a AiClient);

impl LlmTransport for TestTransport<'_> {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        Ok(self.0.complete(system, user).await?)
    }
}

async fn test_model(
    service: Service,
    model: String,
    level: Option<String>,
    keys: Arc<dyn KeyStore>,
) -> Result<AiTestResult, AiFailure> {
    let client = AiClient::new(service, model, keys)
        .key_optional()
        .with_level(level);
    LlmChecker::new(
        TestTransport(&client),
        LlmConfig::default(),
        Dialect::American,
    )
    .check_missing(vec![SAMPLE.to_owned()])
    .await
    .map_err(|error| {
        error
            .downcast_ref::<harper_ai_client::Error>()
            .map_or(AiFailure::Response, |error| error.kind.into())
    })?;
    Ok(AiTestResult {
        milliseconds: client.request_time().as_millis() as u64,
        level_rejected: client.level_rejected().await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use harper_ai_client::{ApiKey, StoreError};
    use std::{sync::Mutex, time::Duration};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    struct NoKeys;

    impl KeyStore for NoKeys {
        fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
            Ok(None)
        }
        fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
            Err(StoreError::Unavailable)
        }
        fn delete(&self, _: &Service) -> Result<(), StoreError> {
            Err(StoreError::Unavailable)
        }
    }

    /// Waits, as a keychain does while it asks for the password.
    struct SlowKeys;

    impl KeyStore for SlowKeys {
        fn read(&self, _: &Service) -> Result<Option<ApiKey>, StoreError> {
            std::thread::sleep(Duration::from_secs(1));
            Ok(None)
        }
        fn write(&self, _: &Service, _: &ApiKey) -> Result<(), StoreError> {
            Err(StoreError::Unavailable)
        }
        fn delete(&self, _: &Service) -> Result<(), StoreError> {
            Err(StoreError::Unavailable)
        }
    }

    /// A service that gives these answers in turn. Returns the requests it gets.
    async fn serve(answers: Vec<(u16, serde_json::Value)>) -> (Service, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        tokio::spawn(async move {
            for (status, body) in answers {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                let request = loop {
                    socket.read_buf(&mut bytes).await.unwrap();
                    let text = String::from_utf8_lossy(&bytes).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let size = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length: "))
                            .map_or(0, |size| size.parse().unwrap());
                        if body.len() >= size {
                            break text;
                        }
                    }
                };
                seen.lock().unwrap().push(request);
                tokio::time::sleep(Duration::from_millis(20)).await;
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} Mock\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        let service = service(AiProvider::OpenAiCompatible, &address).unwrap();
        (service, requests)
    }

    fn answer(content: &str) -> (u16, serde_json::Value) {
        (
            200,
            serde_json::json!({"choices":[{"message":{"content":content}}]}),
        )
    }

    async fn test(
        answers: Vec<(u16, serde_json::Value)>,
        level: Option<&str>,
    ) -> (Result<AiTestResult, AiFailure>, Vec<String>) {
        let (service, requests) = serve(answers).await;
        let level = level.map(str::to_owned);
        let result = test_model(service, "writer".to_owned(), level, Arc::new(NoKeys)).await;
        let requests = requests.lock().unwrap().clone();
        (result, requests)
    }

    #[tokio::test]
    async fn a_test_sends_only_the_sample() {
        let (result, requests) = test(vec![answer(r#"{"fixes":[]}"#)], Some("low")).await;
        assert!(!result.unwrap().level_rejected);
        assert_eq!(requests.len(), 1);
        assert!(requests[0].contains(SAMPLE));
        assert!(requests[0].contains(r#""reasoning_effort":"low""#));
    }

    #[tokio::test]
    async fn a_test_reports_a_refused_level() {
        let refusal = serde_json::json!({"error":{"param":"reasoning_effort"}});
        let answers = vec![(400, refusal), answer(r#"{"fixes":[]}"#)];
        let (result, requests) = test(answers, Some("high")).await;
        assert!(result.unwrap().level_rejected);
        assert!(!requests[1].contains("reasoning_effort"));
    }

    #[tokio::test]
    async fn a_test_does_not_time_the_key() {
        let (service, _) = serve(vec![answer(r#"{"fixes":[]}"#)]).await;
        let result = test_model(service, "writer".to_owned(), None, Arc::new(SlowKeys)).await;
        let milliseconds = result.unwrap().milliseconds;
        assert!((20..1000).contains(&milliseconds), "{milliseconds}");
    }

    #[tokio::test]
    async fn a_test_says_what_went_wrong() {
        for (reply, expected) in [
            ((401, serde_json::json!({})), AiFailure::Credentials),
            (answer("I cannot do that."), AiFailure::Response),
        ] {
            assert_eq!(test(vec![reply], None).await.0.unwrap_err(), expected);
        }
    }

    #[tokio::test]
    async fn models_are_listed_with_their_levels() {
        let list = serde_json::json!({"data":[{"id":"a","effort":{"supported_levels":["low"]}}]});
        let (service, _) = serve(vec![(200, list)]).await;
        assert_eq!(
            serde_json::to_value(list_models(service, Arc::new(NoKeys)).await.unwrap()).unwrap(),
            serde_json::json!([{"id":"a","name":null,"levels":["none","low"]}])
        );

        let remote = super::service(AiProvider::Anthropic, "https://ai.example.com").unwrap();
        let result = list_models(remote, Arc::new(NoKeys)).await;
        assert_eq!(result.unwrap_err(), AiFailure::Credentials);
    }
}
