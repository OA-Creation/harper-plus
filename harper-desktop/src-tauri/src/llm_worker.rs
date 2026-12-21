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
    app_id: String,
    target_id: usize,
}

impl CheckerKey {
    fn matches(
        &self,
        settings: &AiSettings,
        dialect: Dialect,
        dictionary: &MutableDictionary,
        app_id: &str,
        target_id: usize,
    ) -> bool {
        self.settings == *settings
            && self.dialect == dialect
            && self.dictionary == *dictionary
            && self.app_id == app_id
            && self.target_id == target_id
    }
}

struct WorkerResult {
    generation: u64,
    app_id: String,
    target_id: usize,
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
    active: Option<JoinHandle<()>>,
    results_tx: mpsc::Sender<WorkerResult>,
    results_rx: mpsc::Receiver<WorkerResult>,
    generation: u64,
    attempted_generation: Option<u64>,
    app_id: Option<String>,
    target_id: Option<usize>,
    input_source_version: Option<u64>,
    text: Option<String>,
    first_seen: Option<Instant>,
    lints: Vec<Lint>,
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
            active: None,
            results_tx,
            results_rx,
            generation: 0,
            attempted_generation: None,
            app_id: None,
            target_id: None,
            input_source_version: None,
            text: None,
            first_seen: None,
            lints: Vec::new(),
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
        if !input_source_allowed || !app_ai_enabled || !settings.enabled {
            self.cancel();
            self.checker = None;
            self.checker_key = None;
            return Vec::new();
        }
        let (Some(app_id), Some(target_id)) = (app_id, target_id) else {
            self.cancel();
            return Vec::new();
        };

        if self
            .input_source_version
            .is_some_and(|previous| previous != input_source_version)
        {
            self.cancel();
            self.checker = None;
            self.checker_key = None;
        }
        self.input_source_version = Some(input_source_version);

        let now = Instant::now();
        if self
            .checker_key
            .as_ref()
            .is_none_or(|key| !key.matches(settings, dialect, dictionary, app_id, target_id))
        {
            self.cancel();
            self.checker_key = Some(CheckerKey {
                settings: settings.clone(),
                dialect,
                dictionary: dictionary.clone(),
                app_id: app_id.to_owned(),
                target_id,
            });
            self.checker = self.make_checker(settings, dialect, dictionary);
            self.retry_transport_at = now + KEY_CHECK_INTERVAL;
        } else if self.checker.is_none() && now >= self.retry_transport_at {
            self.checker = self.make_checker(settings, dialect, dictionary);
            self.retry_transport_at = now + KEY_CHECK_INTERVAL;
        }

        if self.checker.is_none() {
            self.cancel();
            return Vec::new();
        }

        if self.app_id.as_deref() != Some(app_id)
            || self.target_id != Some(target_id)
            || self.text.as_deref() != Some(text)
        {
            self.cancel_active();
            self.generation = self.generation.wrapping_add(1);
            self.app_id = Some(app_id.to_owned());
            self.target_id = Some(target_id);
            self.text = Some(text.to_owned());
            self.first_seen = Some(now);
            self.attempted_generation = None;
            self.lints.clear();
        }

        self.collect_results(input_source_version);
        if self.active.as_ref().is_some_and(JoinHandle::is_finished) {
            self.active = None;
        }

        if self.attempted_generation != Some(self.generation)
            && self
                .first_seen
                .is_some_and(|start| now.duration_since(start) >= SENTENCE_DEBOUNCE)
        {
            self.start_check(app_id, input_source_version, text);
        }

        self.lints.clone()
    }

    /// Drops queued and in-flight work and makes every pending reply stale.
    pub fn cancel(&mut self) {
        if self.active.is_none()
            && self.app_id.is_none()
            && self.text.is_none()
            && self.input_source_version.is_none()
            && self.lints.is_empty()
        {
            return;
        }
        self.cancel_active();
        self.generation = self.generation.wrapping_add(1);
        self.attempted_generation = None;
        self.app_id = None;
        self.target_id = None;
        self.input_source_version = None;
        self.text = None;
        self.first_seen = None;
        self.lints.clear();
    }

    fn cancel_active(&mut self) {
        if let Some(active) = self.active.take() {
            active.abort();
        }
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

    fn collect_results(&mut self, input_source_version: u64) {
        while let Ok(result) = self.results_rx.try_recv() {
            if result.generation == self.generation
                && self.app_id.as_deref() == Some(&result.app_id)
                && self.target_id == Some(result.target_id)
                && self.input_source_version == Some(input_source_version)
                && result.input_source_version == input_source_version
                && self.text.as_deref() == Some(&result.text)
            {
                self.lints = result.lints;
            }
        }
    }

    fn start_check(&mut self, app_id: &str, input_source_version: u64, text: &str) {
        let Some(checker) = self.checker.clone() else {
            return;
        };
        let results_tx = self.results_tx.clone();
        let app_id = app_id.to_owned();
        let Some(target_id) = self.target_id else {
            return;
        };
        let text = text.to_owned();
        let generation = self.generation;
        let Some(current_input_source_version) = self.input_source_version else {
            return;
        };
        if current_input_source_version != input_source_version {
            return;
        }
        let input_source_version = current_input_source_version;
        self.attempted_generation = Some(generation);

        self.active = Some(self.runtime.spawn(async move {
            let document = Document::new_markdown_default_curated(&text);
            let lookup = checker.lock().await.lookup(&document);
            let _ = results_tx.send(WorkerResult {
                generation,
                app_id: app_id.clone(),
                target_id,
                input_source_version,
                text: text.clone(),
                lints: lookup.lints,
            });

            if !lookup.missing.is_empty() {
                let _ = checker.lock().await.check_missing(lookup.missing).await;
                let lints = checker.lock().await.lookup(&document).lints;
                let _ = results_tx.send(WorkerResult {
                    generation,
                    app_id,
                    target_id,
                    input_source_version,
                    text,
                    lints,
                });
            }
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
