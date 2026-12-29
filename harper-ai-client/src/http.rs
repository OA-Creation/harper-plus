//! Adapted from Lantern ai/{mod,router,anthropic,openai_compat,provider_words}.rs.
//! MIT, see LICENSE-Lantern. Dropping the completion future cancels the request.

use super::*;

mod limits;
#[cfg(test)]
mod mock;
mod models;
pub use limits::{ModelCheck, Usage};
pub use models::{LEVEL_OFF, LEVEL_ON, ModelInfo, is_level};
use reqwest::{Client, RequestBuilder, header::HeaderValue};
use serde_json::{Value, json};
use std::{
    fmt,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Failure {
    Credentials,
    Permission,
    Request,
    /// The model or the address does not exist.
    NotFound,
    /// The account has no credit left.
    Balance,
    RateLimit,
    /// Not sent, because the service asked for a short pause.
    Paused,
    Offline,
    Timeout,
    Response,
    Server,
    /// Not sent, because the server on this computer runs the model on another one.
    Elsewhere,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Error {
    pub provider: Provider,
    pub kind: Failure,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.provider {
            Provider::Anthropic => "Anthropic",
            Provider::OpenAiCompatible => "OpenAI-compatible service",
        };
        let hint = match self.kind {
            Failure::Credentials => {
                "Harper could not use your API key (密钥). Check the key and your keychain (钥匙串)."
            }
            Failure::Permission => {
                "Access was denied (被拒绝). Check that your account can use this model."
            }
            Failure::Request | Failure::NotFound => {
                "The service rejected (拒绝) the request. Check the service address and model name."
            }
            Failure::RateLimit | Failure::Balance | Failure::Paused => {
                "You reached a usage limit (用量限制). Try again later, or check your balance (余额)."
            }
            Failure::Offline => {
                "Harper could not connect. Check your network and the service address."
            }
            Failure::Timeout => "The service took too long to answer. Try again later.",
            Failure::Response => {
                "Harper could not read the answer. Check the service type and address."
            }
            Failure::Server => "The service is not working now. Try again later.",
            Failure::Elsewhere => {
                "This model does not run on your computer, so Harper sent it no text."
            }
        };
        write!(f, "{name}: {hint}")
    }
}
impl std::error::Error for Error {}

pub trait Transport: Send + Sync {
    fn complete(
        &self,
        system: &str,
        user: &str,
    ) -> impl Future<Output = Result<String, Error>> + Send;
}

pub struct AiClient {
    service: Service,
    model: String,
    keys: Arc<dyn KeyStore>,
    timeout: Duration,
    /// See [`Self::answer_within`].
    answer_limit: Option<Duration>,
    key_optional: bool,
    /// See [`Self::ask_for_json`].
    ask_for_json: bool,
    level: Option<String>,
    request_time: Mutex<Duration>,
    limited_until: Mutex<Option<tokio::time::Instant>>,
}

/// A service on this computer gets requests directly, because a proxy could be on another one.
fn http_client(service: &Service) -> Result<&'static Client, Failure> {
    static LOCAL: OnceLock<Result<Client, Failure>> = OnceLock::new();
    static REMOTE: OnceLock<Result<Client, Failure>> = OnceLock::new();
    let (client, builder, connect_seconds) = if service.is_local() {
        (&LOCAL, Client::builder().no_proxy(), 2)
    } else {
        (&REMOTE, Client::builder(), 15)
    };
    client
        .get_or_init(|| {
            builder
                .connect_timeout(Duration::from_secs(connect_seconds))
                .pool_idle_timeout(Duration::from_secs(90))
                .tcp_keepalive(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| Failure::Offline)
        })
        .as_ref()
        .map_err(|e| *e)
}

impl Service {
    fn endpoint(&self, path: &str) -> String {
        let base = &self.base;
        let suffixes: &[&str] = match self.provider {
            Provider::Anthropic => &["/messages"],
            Provider::OpenAiCompatible => &["/chat/completions", "/responses"],
        };
        let route = base
            .split_once("://")
            .and_then(|(_, host)| host.find('/').map(|i| &host[i..]))
            .unwrap_or_default();
        for suffix in suffixes {
            if route.ends_with(suffix) {
                return format!("{}/{path}", &base[..base.len() - suffix.len()]);
            }
        }
        let versioned = route
            .rsplit('/')
            .next()
            .and_then(|s| s.strip_prefix('v'))
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()));
        if versioned {
            format!("{base}/{path}")
        } else {
            format!("{base}/v1/{path}")
        }
    }
}

impl Service {
    /// A path outside the API's own, such as the native API of a local model server.
    fn at_root(&self, path: &str) -> String {
        let host = self.base.find("://").map_or(0, |i| i + 3);
        let end = self.base[host..]
            .find('/')
            .map_or(self.base.len(), |i| host + i);
        format!("{}/{path}", &self.base[..end])
    }
}

impl AiClient {
    pub fn new(service: Service, model: impl Into<String>, keys: Arc<dyn KeyStore>) -> Self {
        // A model on this computer first has to load, and then writes more slowly.
        let timeout = Duration::from_secs(if service.is_local() { 180 } else { 60 });
        Self {
            service,
            model: model.into(),
            keys,
            timeout,
            answer_limit: None,
            key_optional: false,
            ask_for_json: false,
            level: None,
            request_time: Mutex::default(),
            limited_until: Mutex::default(),
        }
    }

    /// How long the last answered request of this client took, without reading the key.
    pub fn request_time(&self) -> Duration {
        *self.request_time.lock().unwrap()
    }

    /// Tells that the user saved or deleted a key.
    pub fn key_changed(&self) {
        self.keys.read_again();
    }

    /// Asks the model to think at this level. Without a level, the service uses its default.
    pub fn with_level(mut self, level: Option<String>) -> Self {
        if matches!(level.as_deref(), Some("high" | "xhigh" | "max")) {
            self.timeout = self.timeout.max(Duration::from_secs(120));
        }
        self.level = level;
        self
    }

    /// Lets requests to a service on this computer go without a key when none is saved.
    pub fn key_optional(mut self) -> Self {
        self.key_optional = self.service.is_local();
        self
    }

    /// Has the server write nothing but a JSON object, because small models often break its syntax.
    /// Servers that refuse this get their requests as before. See [`Self::complete_without_json`].
    pub fn ask_for_json(mut self) -> Self {
        self.ask_for_json = self.service.provider == Provider::OpenAiCompatible;
        self
    }

    /// Gives up on an answer after `limit`, because another service can answer instead. Unlike the
    /// usual limit, this one includes the wait for an earlier request to the same model.
    pub fn answer_within(mut self, limit: Duration) -> Self {
        self.answer_limit = Some(limit);
        self
    }

    fn error(&self, kind: Failure) -> Error {
        Error {
            provider: self.service.provider,
            kind,
        }
    }

    fn body(&self, system: &str, user: &str, level: Option<&str>) -> (&'static str, Value) {
        let (path, mut body) = match self.service.provider {
            Provider::Anthropic => (
                "messages",
                json!({
                    "model": self.model, "max_tokens": 8192,
                    "system": [{"type":"text","text":system,"cache_control":{"type":"ephemeral"}}],
                    "messages":[{"role":"user","content":user}]
                }),
            ),
            Provider::OpenAiCompatible => (
                "chat/completions",
                json!({
                    "model": self.model,
                    "messages":[{"role":"system","content":system},{"role":"user","content":user}]
                }),
            ),
        };
        match (self.service.provider, level) {
            (_, None) => (),
            (Provider::Anthropic, Some(LEVEL_OFF)) => {
                body["thinking"] = json!({"type": "disabled"});
            }
            (Provider::Anthropic, Some(level)) => {
                body["output_config"] = json!({ "effort": level });
                // Thinking counts towards the limit.
                body["max_tokens"] = json!(16_384);
            }
            // Any level turns thinking on in models that can only turn it on or off.
            (Provider::OpenAiCompatible, Some(LEVEL_ON)) => {
                body["reasoning_effort"] = json!("medium");
            }
            (Provider::OpenAiCompatible, Some(level)) => {
                body["reasoning_effort"] = json!(level);
            }
        }
        (path, body)
    }

    async fn authorize(&self, request: RequestBuilder) -> Result<RequestBuilder, Failure> {
        let keys = self.keys.clone();
        let service = self.service.clone();
        let key = tokio::task::spawn_blocking(move || keys.read(&service))
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(Failure::Credentials)?;
        let key = match key {
            Some(key) => key,
            None if self.key_optional => return Ok(request),
            None => return Err(Failure::Credentials),
        };
        Ok(match self.service.provider {
            Provider::Anthropic => {
                let mut value =
                    HeaderValue::from_str(key.expose()).map_err(|_| Failure::Credentials)?;
                value.set_sensitive(true);
                request
                    .header("x-api-key", value)
                    .header("anthropic-version", "2023-06-01")
            }
            Provider::OpenAiCompatible => request.bearer_auth(key.expose()),
        })
    }

    async fn send(
        &self,
        request: RequestBuilder,
        level: Option<&str>,
        state: &mut limits::State,
    ) -> Result<Value, Failure> {
        let network = |e: reqwest::Error| {
            if e.is_timeout() {
                Failure::Timeout
            } else {
                Failure::Offline
            }
        };
        let request = self.authorize(request).await?;
        let start = Instant::now();
        let mut response = request.send().await.map_err(network)?;
        state.observe(response.status(), response.headers());
        match response.status().as_u16() {
            200..=299 => (),
            401 => return Err(Failure::Credentials),
            403 => return Err(Failure::Permission),
            402 => return Err(Failure::Balance),
            404 => return Err(Failure::NotFound),
            429 => return Err(Failure::RateLimit),
            408 | 504 => return Err(Failure::Timeout),
            500.. => return Err(Failure::Server),
            400 | 422 if let Some(level) = level => {
                let mut answer = Vec::new();
                while answer.len() < 64 * 1024
                    && let Ok(Some(chunk)) = response.chunk().await
                {
                    answer.extend_from_slice(&chunk);
                }
                if models::blames_level(&answer) {
                    state.rejected_levels.push(level.to_owned());
                }
                return Err(Failure::Request);
            }
            _ => return Err(Failure::Request),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(Failure::Response);
            }
            bytes.extend_from_slice(&chunk);
        }
        let value = serde_json::from_slice(&bytes).map_err(|_| Failure::Response)?;
        *self.request_time.lock().unwrap() = start.elapsed();
        Ok(value)
    }

    fn parse(&self, value: &Value) -> Result<String, Failure> {
        let text = match self.service.provider {
            Provider::Anthropic => value["content"]
                .as_array()
                .ok_or(Failure::Response)?
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect(),
            Provider::OpenAiCompatible => value["choices"][0]["message"]["content"]
                .as_str()
                .ok_or(Failure::Response)?
                .to_owned(),
        };
        if text.trim().is_empty() {
            Err(Failure::Response)
        } else {
            Ok(text)
        }
    }
}
