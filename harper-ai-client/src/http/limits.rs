//! Adapted from Lantern ai/{rate_limit,usage,model_check,router}.rs (MIT, see LICENSE-Lantern).
use super::*;
use std::collections::HashMap;
use tokio::{sync::Mutex as AsyncMutex, time::Instant};

/// After a longer pause, callers should not wait for it.
const SHORT_PAUSE: Duration = Duration::from_secs(120);

/// A single failure can have another reason, such as a server that just restarted.
const MAX_JSON_FAILURES: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Input tokens excluding cache reads and cache writes.
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl Usage {
    fn record(&mut self, usage: &Value) {
        let count = |name: &str| usage[name].as_u64().unwrap_or(0);
        let cached = usage["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .unwrap_or(0);
        let (input, output, read, write) = if usage.get("input_tokens").is_some() {
            (
                count("input_tokens"),
                count("output_tokens"),
                count("cache_read_input_tokens"),
                count("cache_creation_input_tokens"),
            )
        } else {
            (
                count("prompt_tokens").saturating_sub(cached),
                count("completion_tokens"),
                cached,
                0,
            )
        };
        self.input = self.input.saturating_add(input);
        self.output = self.output.saturating_add(output);
        self.cache_read = self.cache_read.saturating_add(read);
        self.cache_write = self.cache_write.saturating_add(write);
    }
}

#[derive(Default)]
pub struct State {
    usage: Usage,
    paused_until: Option<Instant>,
    failures: u32,
    next_start: Option<Instant>,
    /// The levels that the service refused for this model.
    pub rejected_levels: Vec<String>,
    /// How many requests in a row failed while they asked for JSON, and not without it.
    json_failures: u32,
}

impl State {
    pub fn observe(&mut self, status: reqwest::StatusCode, headers: &reqwest::header::HeaderMap) {
        if status == 429 {
            let seconds = headers
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or_else(|| 2 << self.failures.min(5))
                .clamp(1, 86400);
            self.paused_until = Some(Instant::now() + Duration::from_secs(seconds));
            self.failures = self.failures.saturating_add(1);
        } else if status.is_success() {
            self.failures = 0;
        }
    }
}

type Buckets = HashMap<(String, String), Arc<AsyncMutex<State>>>;

#[derive(Debug, PartialEq, Eq)]
pub enum ModelCheck {
    Offered,
    Unlisted,
    Unavailable(Error),
}

impl AiClient {
    fn bucket(&self) -> Arc<AsyncMutex<State>> {
        static BUCKETS: OnceLock<Mutex<Buckets>> = OnceLock::new();
        BUCKETS
            .get_or_init(Mutex::default)
            .lock()
            .unwrap()
            .entry((self.service.account(), self.model.clone()))
            .or_default()
            .clone()
    }

    pub async fn usage(&self) -> Usage {
        self.bucket().lock().await.usage
    }

    /// Whether the service refused the level of this client. Requests then go without one.
    pub async fn level_rejected(&self) -> bool {
        let Some(level) = &self.level else {
            return false;
        };
        self.bucket().lock().await.rejected_levels.contains(level)
    }

    pub async fn limited(&self, request: RequestBuilder) -> Result<Value, Failure> {
        self.limited_at(request.timeout(self.timeout), None).await
    }

    /// How long the limit still lasts that a request of this client ran into.
    pub fn limited_for(&self) -> Option<Duration> {
        let until = (*self.limited_until.lock().unwrap())?;
        until.checked_duration_since(Instant::now())
    }

    // Serialize requests per provider and model. A cancelled future releases the lock.
    async fn limited_at(
        &self,
        request: RequestBuilder,
        level: Option<&str>,
    ) -> Result<Value, Failure> {
        let bucket = self.bucket();
        let mut state = bucket.lock().await;
        if let Some(until) = state.paused_until
            && until > Instant::now()
        {
            *self.limited_until.lock().unwrap() = state.paused_until;
            return Err(if until <= Instant::now() + SHORT_PAUSE {
                Failure::Paused
            } else {
                Failure::RateLimit
            });
        }
        if let Some(start) = state.next_start {
            tokio::time::sleep_until(start).await;
        }
        // A server on this computer needs no pause between requests.
        state.next_start =
            (!self.service.is_local()).then(|| Instant::now() + Duration::from_millis(250));
        let result = self.send(request, level, &mut state).await;
        *self.limited_until.lock().unwrap() = state.paused_until;
        let value = result?;
        state.usage.record(&value["usage"]);
        Ok(value)
    }

    /// Advisory only. Relays may serve manually entered models they omit from their lists.
    pub async fn check_model(&self) -> ModelCheck {
        let client = match http_client(&self.service) {
            Ok(c) => c,
            Err(e) => return ModelCheck::Unavailable(self.error(e)),
        };
        let value = match self
            .limited(client.get(self.service.endpoint("models")))
            .await
        {
            Ok(v) => v,
            Err(e) => return ModelCheck::Unavailable(self.error(e)),
        };
        let Some(list) = value["data"]
            .as_array()
            .or_else(|| value["models"].as_array())
        else {
            return ModelCheck::Unavailable(self.error(Failure::Response));
        };
        let mut result = ModelCheck::Unavailable(self.error(Failure::Response));
        for id in list
            .iter()
            .filter_map(|item| item["id"].as_str().or_else(|| item["name"].as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let id = id.strip_prefix("models/").unwrap_or(id);
            if id.eq_ignore_ascii_case(self.model.trim())
                || undated(id).eq_ignore_ascii_case(self.model.trim())
            {
                return ModelCheck::Offered;
            }
            result = ModelCheck::Unlisted;
        }
        result
    }
}

pub fn undated(name: &str) -> &str {
    fn digits(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
    }
    for (length, parts) in [(9, [8, 0, 0]), (11, [4, 2, 2])] {
        let Some(cut) = name.len().checked_sub(length) else {
            continue;
        };
        if cut == 0 || !name.is_char_boundary(cut) {
            continue;
        }
        let (head, tail) = name.split_at(cut);
        let mut pieces = tail.split('-').skip(1);
        if tail.starts_with('-')
            && parts.iter().filter(|width| **width > 0).all(|width| {
                pieces
                    .next()
                    .is_some_and(|piece| piece.len() == *width && digits(piece))
            })
            && pieces.next().is_none()
        {
            return head;
        }
    }
    name
}

impl Transport for AiClient {
    async fn complete(&self, system: &str, user: &str) -> Result<String, Error> {
        let json = self.asks_for_json().await;
        let result = self.request(system, user, json).await;
        if json && result.is_ok() {
            self.bucket().lock().await.json_failures = 0;
        }
        result
    }
}

impl AiClient {
    /// Whether [`Transport::complete`] still asks for JSON.
    pub async fn asks_for_json(&self) -> bool {
        self.ask_for_json && self.bucket().lock().await.json_failures < MAX_JSON_FAILURES
    }

    /// Repeats a request that failed while it asked for JSON. If this keeps working, later requests
    /// do not ask for it either.
    pub async fn complete_without_json(&self, system: &str, user: &str) -> Result<String, Error> {
        // Counts first, because the caller may not wait until the answer is there.
        self.bucket().lock().await.json_failures += 1;
        let result = self.request(system, user, false).await;
        if result.is_err() {
            let bucket = self.bucket();
            let mut state = bucket.lock().await;
            state.json_failures = state.json_failures.saturating_sub(1);
        }
        result
    }

    async fn request(&self, system: &str, user: &str, json: bool) -> Result<String, Error> {
        let http = http_client(&self.service).map_err(|e| self.error(e))?;
        let send = |level| {
            let (path, mut body) = self.body(system, user, level);
            if json {
                body["response_format"] = json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": "answer",
                        // Some servers allow only an empty object without the second line.
                        "schema": {
                            "type": "object",
                            "additionalProperties": true
                        }
                    }
                });
            }
            let request = http
                .post(self.service.endpoint(path))
                .timeout(self.timeout)
                .json(&body);
            self.limited_at(request, level)
        };
        let answer = async {
            let mut level = self.level.as_deref();
            if self.level_rejected().await {
                level = None;
            }
            let mut result = send(level).await;
            if level.is_some() && result == Err(Failure::Request) && self.level_rejected().await {
                result = send(None).await;
            }
            result
        };
        let result = match self.answer_limit {
            Some(limit) => tokio::time::timeout(limit, answer)
                .await
                .unwrap_or(Err(Failure::Timeout)),
            None => answer.await,
        };
        result
            .and_then(|v| self.parse(&v))
            .map_err(|e| self.error(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Memory;

    #[test]
    fn retry_after_overrides_exponential_backoff_and_success_resets_it() {
        use reqwest::{StatusCode, header::HeaderMap};
        let mut state = State::default();
        let mut headers = HeaderMap::new();
        for expected in [2, 4, 8, 16, 32, 64, 64] {
            let start = Instant::now();
            state.observe(StatusCode::TOO_MANY_REQUESTS, &headers);
            assert_eq!((state.paused_until.unwrap() - start).as_secs(), expected);
        }
        headers.insert("retry-after", HeaderValue::from_static("17"));
        let start = Instant::now();
        state.observe(StatusCode::TOO_MANY_REQUESTS, &headers);
        assert_eq!((state.paused_until.unwrap() - start).as_secs(), 17);
        state.observe(StatusCode::OK, &headers);
        assert_eq!(state.failures, 0);
    }

    #[tokio::test]
    async fn only_a_short_pause_is_worth_waiting_for() {
        let service = Service::new(Provider::Anthropic, "http://127.0.0.1:9").unwrap();
        let client = AiClient::new(service, "paused", Arc::new(Memory::default()));
        for (seconds, expected) in [(100, Failure::Paused), (3600, Failure::RateLimit)] {
            client.bucket().lock().await.paused_until =
                Some(Instant::now() + Duration::from_secs(seconds));
            assert_eq!(client.complete("s", "u").await.unwrap_err().kind, expected);
        }
    }

    #[test]
    fn totals_exclude_cached_input() {
        let mut usage = Usage::default();
        usage.record(&json!({"input_tokens":3,"output_tokens":4,"cache_read_input_tokens":5,"cache_creation_input_tokens":6}));
        usage.record(&json!({"prompt_tokens":8,"completion_tokens":9,"prompt_tokens_details":{"cached_tokens":7}}));
        usage.record(&Value::Null);
        assert_eq!(
            usage,
            Usage {
                input: 4,
                output: 13,
                cache_read: 12,
                cache_write: 6
            }
        );
    }
}
