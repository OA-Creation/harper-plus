//! Adapted from Lantern ai/{mod,router,anthropic,openai_compat,provider_words}.rs.
//! MIT, see LICENSE-Lantern. Dropping the completion future cancels the request.

use super::*;

#[cfg(test)]
mod mock;
use reqwest::{Client, RequestBuilder, header::HeaderValue};
use serde_json::{Value, json};
use std::{
    fmt,
    sync::{Arc, OnceLock},
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Credentials,
    Permission,
    Request,
    RateLimit,
    Offline,
    Timeout,
    Response,
    Server,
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
            Provider::OpenAiCompatible => "OpenAI 兼容服务",
        };
        let hint = match self.kind {
            Failure::Credentials => "凭据不可用，请检查钥匙串和 API 密钥。",
            Failure::Permission => "权限不足，请检查模型访问权限。",
            Failure::Request => "请求被拒绝，请检查服务地址和模型名称。",
            Failure::RateLimit => "已达用量限制，请稍后重试或检查额度。",
            Failure::Offline => "连接失败，请检查网络和服务地址。",
            Failure::Timeout => "请求超时，请稍后重试。",
            Failure::Response => "响应格式异常，请检查服务协议。",
            Failure::Server => "服务暂不可用，请稍后重试。",
        };
        write!(f, "{name} {hint}")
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
}

fn http_client() -> Result<&'static Client, Failure> {
    static CLIENT: OnceLock<Result<Client, Failure>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(15))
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

impl AiClient {
    pub fn new(service: Service, model: impl Into<String>, keys: Arc<dyn KeyStore>) -> Self {
        Self {
            service,
            model: model.into(),
            keys,
            timeout: Duration::from_secs(30),
        }
    }

    fn error(&self, kind: Failure) -> Error {
        Error {
            provider: self.service.provider,
            kind,
        }
    }

    fn body(&self, system: &str, user: &str) -> (&'static str, Value) {
        match self.service.provider {
            Provider::Anthropic => (
                "messages",
                json!({
                    "model": self.model, "max_tokens": 4096,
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
        }
    }

    async fn authorize(&self, request: RequestBuilder) -> Result<RequestBuilder, Failure> {
        let keys = self.keys.clone();
        let service = self.service.clone();
        let key = tokio::task::spawn_blocking(move || keys.read(&service))
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .ok_or(Failure::Credentials)?;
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

    async fn send(&self, request: RequestBuilder) -> Result<Value, Failure> {
        let network = |e: reqwest::Error| {
            if e.is_timeout() {
                Failure::Timeout
            } else {
                Failure::Offline
            }
        };
        let mut response = self
            .authorize(request)
            .await?
            .timeout(self.timeout)
            .send()
            .await
            .map_err(network)?;
        match response.status().as_u16() {
            200..=299 => (),
            401 => return Err(Failure::Credentials),
            403 => return Err(Failure::Permission),
            402 | 429 => return Err(Failure::RateLimit),
            408 | 504 => return Err(Failure::Timeout),
            500.. => return Err(Failure::Server),
            _ => return Err(Failure::Request),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(network)? {
            if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                return Err(Failure::Response);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes).map_err(|_| Failure::Response)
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

impl Transport for AiClient {
    async fn complete(&self, system: &str, user: &str) -> Result<String, Error> {
        let (path, body) = self.body(system, user);
        let request = http_client()
            .map_err(|e| self.error(e))?
            .post(self.service.endpoint(path))
            .json(&body);
        self.send(request)
            .await
            .and_then(|v| self.parse(&v))
            .map_err(|e| self.error(e))
    }
}
