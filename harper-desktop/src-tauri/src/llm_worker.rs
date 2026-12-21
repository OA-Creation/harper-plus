use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use harper_ai_client::{AiClient, Provider, Service, Transport};
use harper_core::{
    Dialect, Document,
    linting::Lint,
    spell::{Dictionary, MutableDictionary},
};
use harper_llm::{LLM_ORIGIN_TAG, LlmChecker, LlmConfig, LlmTransport};
use tokio::{
    runtime::{Builder, Runtime},
    sync::Mutex,
    task::JoinHandle,
};

use crate::config::{AiProvider, AiSettings};

const SENTENCE_DEBOUNCE: Duration = Duration::from_millis(600);
const KEY_CHECK_INTERVAL: Duration = Duration::from_secs(1);
const MAX_TARGET_STATES: usize = 128;
type TransportFactory<T> = Box<dyn Fn(&AiSettings) -> Option<T>>;

pub struct LlmCheckRequest<'a> {
    pub app_id: Option<&'a str>,
    pub target_id: Option<usize>,
    pub input_source_version: u64,
    pub text: &'a str,
    pub input_source_allowed: bool,
    pub app_ai_enabled: bool,
    pub settings: &'a AiSettings,
    pub dialect: Dialect,
    pub dictionary: &'a MutableDictionary,
}

struct CheckerKey {
    settings: AiSettings,
    dialect: Dialect,
    dictionary: MutableDictionary,
}

impl CheckerKey {
    fn matches(
        &self,
        settings: &AiSettings,
        dialect: Dialect,
        dictionary: &MutableDictionary,
    ) -> bool {
        self.settings == *settings && self.dialect == dialect && self.dictionary == *dictionary
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TargetKey {
    app_id: String,
    target_id: usize,
}

struct TargetState {
    generation: u64,
    active: Option<JoinHandle<()>>,
    attempted: bool,
    input_source_version: u64,
    text: String,
    first_seen: Instant,
    lints: Vec<Lint>,
    seen_this_pass: bool,
}

struct WorkerResult {
    generation: u64,
    key: TargetKey,
    input_source_version: u64,
    text: String,
    lints: Vec<Lint>,
}

/// Runs sentence checks away from the highlighter event loop.
pub struct LlmWorker<T: LlmTransport + 'static> {
    runtime: Runtime,
    make_transport: TransportFactory<T>,
    checker: Option<Arc<Mutex<LlmChecker<T>>>>,
    checker_key: Option<CheckerKey>,
    retry_transport_at: Instant,
    results_tx: mpsc::Sender<WorkerResult>,
    results_rx: mpsc::Receiver<WorkerResult>,
    input_source_version: Option<u64>,
    next_generation: u64,
    states: BTreeMap<TargetKey, TargetState>,
}

impl<T: LlmTransport + 'static> LlmWorker<T> {
    pub fn new(make_transport: impl Fn(&AiSettings) -> Option<T> + 'static) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("harper-ai-checker")
            .enable_all()
            .build()
            .expect("failed to start the AI checker runtime");
        let (results_tx, results_rx) = mpsc::channel();

        Self {
            runtime,
            make_transport: Box::new(make_transport),
            checker: None,
            checker_key: None,
            retry_transport_at: Instant::now(),
            results_tx,
            results_rx,
            input_source_version: None,
            next_generation: 0,
            states: BTreeMap::new(),
        }
    }

    /// Returns the cached AI lints for the current editor text and starts a debounced request.
    /// A missing app ID is a cancellation signal from the OS broker.
    pub fn lints(&mut self, request: LlmCheckRequest<'_>) -> Vec<Lint> {
        let LlmCheckRequest {
            app_id,
            target_id,
            input_source_version,
            text,
            input_source_allowed,
            app_ai_enabled,
            settings,
            dialect,
            dictionary,
        } = request;
        if !input_source_allowed || !settings.enabled {
            self.cancel();
            return Vec::new();
        }
        let (Some(app_id), Some(target_id)) = (app_id, target_id) else {
            self.cancel_pending();
            self.input_source_version = None;
            return Vec::new();
        };
        if !app_ai_enabled {
            self.cancel_app(app_id);
            return Vec::new();
        }

        if self
            .input_source_version
            .is_some_and(|previous| previous != input_source_version)
        {
            self.cancel_pending();
        }
        self.input_source_version = Some(input_source_version);

        let now = Instant::now();
        if self
            .checker_key
            .as_ref()
            .is_none_or(|key| !key.matches(settings, dialect, dictionary))
        {
            self.cancel_pending();
            self.checker_key = Some(CheckerKey {
                settings: settings.clone(),
                dialect,
                dictionary: dictionary.clone(),
            });
            self.checker = self.make_checker(settings, dialect, dictionary);
            self.retry_transport_at = now + KEY_CHECK_INTERVAL;
            self.input_source_version = Some(input_source_version);
        } else if self.checker.is_none() && now >= self.retry_transport_at {
            self.checker = self.make_checker(settings, dialect, dictionary);
            self.retry_transport_at = now + KEY_CHECK_INTERVAL;
        }

        if self.checker.is_none() {
            return Vec::new();
        }

        let key = TargetKey {
            app_id: app_id.to_owned(),
            target_id,
        };
        if !self.states.contains_key(&key) && self.states.len() >= MAX_TARGET_STATES {
            let oldest = self
                .states
                .iter()
                .filter(|(candidate, _)| *candidate != &key)
                .min_by_key(|(_, state)| state.first_seen)
                .map(|(candidate, _)| candidate.clone());
            if let Some(oldest) = oldest
                && let Some(mut state) = self.states.remove(&oldest)
                && let Some(active) = state.active.take()
            {
                active.abort();
            }
        }
        if !self.states.contains_key(&key) {
            let generation = self.next_generation;
            self.next_generation = self.next_generation.wrapping_add(1);
            self.states.insert(
                key.clone(),
                TargetState {
                    generation,
                    active: None,
                    attempted: false,
                    input_source_version,
                    text: text.to_owned(),
                    first_seen: now,
                    lints: Vec::new(),
                    seen_this_pass: false,
                },
            );
        }
        let changed = self.states.get(&key).is_some_and(|state| {
            state.input_source_version != input_source_version || state.text != text
        });
        let generation = if changed {
            let generation = self.next_generation;
            self.next_generation = self.next_generation.wrapping_add(1);
            Some(generation)
        } else {
            None
        };
        let state = self.states.get_mut(&key).expect("target state inserted");
        state.seen_this_pass = true;
        if let Some(generation) = generation {
            if let Some(active) = state.active.take() {
                active.abort();
            }
            state.generation = generation;
            state.input_source_version = input_source_version;
            state.text = text.to_owned();
            state.first_seen = now;
            state.attempted = false;
            state.lints.clear();
        }
        self.collect_results();
        let state = self.states.get_mut(&key).expect("target state inserted");
        if !state.attempted && now.duration_since(state.first_seen) >= SENTENCE_DEBOUNCE {
            self.start_check(&key, input_source_version);
        }
        self.states
            .get(&key)
            .map(|state| state.lints.clone())
            .unwrap_or_default()
    }

    /// Drops queued and in-flight work while preserving the sentence cache.
    pub fn cancel(&mut self) {
        self.cancel_pending();
        self.input_source_version = None;
    }

    /// Removes results for targets that disappeared during a completed OS traversal.
    pub fn complete_pass(&mut self) {
        self.collect_results();
        self.states.retain(|_, state| {
            if !state.seen_this_pass {
                if let Some(active) = state.active.take() {
                    active.abort();
                }
                false
            } else {
                state.seen_this_pass = false;
                true
            }
        });
    }

    pub fn begin_pass(&mut self) {
        for state in self.states.values_mut() {
            state.seen_this_pass = false;
        }
    }

    fn cancel_app(&mut self, app_id: &str) {
        self.states.retain(|key, state| {
            if key.app_id != app_id {
                return true;
            }
            if let Some(active) = state.active.take() {
                active.abort();
            }
            false
        });
    }

    fn cancel_pending(&mut self) {
        let mut generation = self.next_generation;
        for state in self.states.values_mut() {
            if let Some(active) = state.active.take() {
                active.abort();
            }
            state.generation = generation;
            generation = generation.wrapping_add(1);
            state.attempted = false;
            state.lints.clear();
        }
        self.next_generation = generation;
    }

    fn make_checker(
        &self,
        settings: &AiSettings,
        dialect: Dialect,
        dictionary: &MutableDictionary,
    ) -> Option<Arc<Mutex<LlmChecker<T>>>> {
        let transport = (self.make_transport)(settings)?;
        let user_words = dictionary
            .words_iter()
            .map(|word| {
                word.iter()
                    .copied()
                    .flat_map(char::to_lowercase)
                    .collect::<String>()
            })
            .collect::<BTreeSet<_>>();
        let config = LlmConfig {
            user_words: Arc::new(user_words),
            ..LlmConfig::default()
        };
        Some(Arc::new(Mutex::new(LlmChecker::new(
            transport, config, dialect,
        ))))
    }

    fn collect_results(&mut self) {
        while let Ok(result) = self.results_rx.try_recv() {
            if let Some(state) = self.states.get_mut(&result.key)
                && state.seen_this_pass
                && result.generation == state.generation
                && result.input_source_version == state.input_source_version
                && result.text == state.text
            {
                state.lints = result.lints;
            }
        }
        for state in self.states.values_mut() {
            if state.active.as_ref().is_some_and(JoinHandle::is_finished) {
                state.active = None;
            }
        }
    }

    fn start_check(&mut self, key: &TargetKey, input_source_version: u64) {
        let Some(checker) = self.checker.clone() else {
            return;
        };
        let results_tx = self.results_tx.clone();
        let Some(state) = self.states.get_mut(key) else {
            return;
        };
        if state.input_source_version != input_source_version {
            return;
        }
        let text = state.text.clone();
        let generation = state.generation;
        let key = key.clone();
        state.attempted = true;

        state.active = Some(self.runtime.spawn(async move {
            let document = Document::new_markdown_default_curated(&text);
            let mut checker = checker.lock().await;
            let lookup = checker.lookup(&document);
            let _ = results_tx.send(WorkerResult {
                generation,
                key: key.clone(),
                input_source_version,
                text: text.clone(),
                lints: lookup.lints,
            });

            if !lookup.missing.is_empty() {
                // Do not repeatedly send unchanged text after a failure. A text or checker
                // context change can make it eligible for another request.
                let _ = checker.check_missing(lookup.missing).await;
            }
            let lints = checker.lookup(&document).lints;
            let _ = results_tx.send(WorkerResult {
                generation,
                key,
                input_source_version,
                text,
                lints,
            });
        }));
    }
}

/// The adapter keeps provider errors inside `anyhow` without logging request contents.
pub struct AiTransport(AiClient);

impl LlmTransport for AiTransport {
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        self.0
            .complete(system, user)
            .await
            .map_err(anyhow::Error::new)
    }
}

/// Builds a client only when the selected service has a credential in Harper's keychain.
pub fn platform_transport(settings: &AiSettings) -> Option<AiTransport> {
    let provider = match settings.provider {
        AiProvider::Anthropic => Provider::Anthropic,
        AiProvider::OpenAiCompatible => Provider::OpenAiCompatible,
    };
    let service = Service::new(provider, &settings.service_address).ok()?;

    #[cfg(target_os = "macos")]
    {
        use harper_ai_client::{KeyStore, Keychain};

        let keys: Arc<dyn KeyStore> = Arc::new(Keychain);
        if !service.configured(keys.as_ref()).ok()? {
            return None;
        }
        Some(AiTransport(AiClient::new(
            service,
            settings.model.clone(),
            keys,
        )))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (service, settings);
        None
    }
}

/// Leaves Harper's lints intact and drops any overlapping AI suggestion.
pub fn merge_llm_lints(organized: &mut BTreeMap<String, Vec<Lint>>, llm_lints: Vec<Lint>) {
    let kept: Vec<Lint> = llm_lints
        .into_iter()
        .filter(|llm_lint| {
            !organized
                .values()
                .flatten()
                .any(|lint| lint.span.overlaps_with(llm_lint.span))
        })
        .collect();

    if !kept.is_empty() {
        organized.insert(LLM_ORIGIN_TAG.to_owned(), kept);
    }
}

#[cfg(test)]
#[path = "llm_worker_tests.rs"]
mod tests;
