//! Sends sentences to the AI services that are on, until one of them answers.

use std::{
    sync::{
        Arc, Mutex as StdMutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use harper_ai_client::{Error, Failure, Provider};
use harper_core::Document;
use harper_llm::{
    AnswerCutOff, LlmChecker, LlmConfig, LlmTransport, Rewriter, batches, rewrite::VersionsRefused,
};
use tokio::{task::JoinSet, time::timeout};

use crate::ai_route::{AiRoute, Load};
use crate::ai_status::{AiServiceState, AiTrouble, milliseconds};
use crate::config::AiServiceEntry;
use crate::llm_worker::{AiTransport, NotConfirmed, SendPermission, lock, without_answer};

pub trait ServiceTransport: LlmTransport + 'static {
    /// Whether a server on this computer passes the text on to another one. An error means that it
    /// is not known. Sends no text of the user.
    fn runs_elsewhere(&self) -> impl Future<Output = Result<bool, Error>> + Send;

    /// Makes a server on this computer load its model. Sends no text of the user.
    fn load(&self) -> impl Future<Output = Result<(), Error>> + Send;

    /// Whether requests ask the server for JSON only, which it may not know.
    fn asks_for_json(&self) -> impl Future<Output = bool> + Send;

    /// Sends a request again that failed while it asked for JSON.
    fn complete_without_json(
        &self,
        system: &str,
        user: &str,
    ) -> impl Future<Output = anyhow::Result<String>> + Send;

    /// How long the service still refuses requests because of a limit.
    fn limited_for(&self) -> Option<Duration>;

    /// The user saved or deleted a key.
    fn key_changed(&self);
}

impl ServiceTransport for AiTransport {
    async fn runs_elsewhere(&self) -> Result<bool, Error> {
        self.0.runs_elsewhere().await
    }

    async fn load(&self) -> Result<(), Error> {
        self.0.load_model().await
    }

    async fn asks_for_json(&self) -> bool {
        self.0.asks_for_json().await
    }

    async fn complete_without_json(&self, system: &str, user: &str) -> anyhow::Result<String> {
        Ok(self.0.complete_without_json(system, user).await?)
    }

    fn limited_for(&self) -> Option<Duration> {
        self.0.limited_for()
    }

    fn key_changed(&self) {
        self.0.key_changed();
    }
}

/// Who gave an AI suggestion.
#[derive(Debug, Clone, PartialEq)]
pub struct AiSource {
    pub name: String,
    pub local: bool,
}

struct AiService<T> {
    id: String,
    name: String,
    transport: Arc<T>,
    provider: Provider,
    local: bool,
    /// Whether the key was missing or refused, and no request got through since.
    key_failed: AtomicBool,
}

/// The services that are on, in their order. Dropping it stops the loading of models.
pub struct AiServices<T> {
    list: Vec<AiService<T>>,
    route: StdMutex<AiRoute>,
    loads: StdMutex<JoinSet<()>>,
}

impl<T: ServiceTransport> AiServices<T> {
    /// Leaves out the services that cannot be used, and gives `None` when no other is left.
    pub fn new(
        entries: &[AiServiceEntry],
        make_transport: impl Fn(&AiServiceEntry) -> Option<T>,
    ) -> Option<Arc<Self>> {
        let list: Vec<_> = entries
            .iter()
            .filter_map(|entry| {
                Some(AiService {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    transport: Arc::new(make_transport(entry)?),
                    provider: entry.provider.into(),
                    local: entry.is_local(),
                    key_failed: AtomicBool::new(false),
                })
            })
            .collect();
        let route = AiRoute::new(list.iter().map(|service| service.local));
        (!list.is_empty()).then(|| {
            Arc::new(Self {
                list,
                route: StdMutex::new(route),
                loads: StdMutex::default(),
            })
        })
    }

    /// A transport to the first service, without the permission to send.
    pub fn transport(self: &Arc<Self>) -> GatedTransport<T> {
        GatedTransport {
            services: self.clone(),
            service: 0,
            switched: false,
            permission: None,
        }
    }

    pub fn key_failed(&self, service: usize) -> bool {
        self.list[service].key_failed.load(Ordering::Relaxed)
    }

    pub fn all_keys_failed(&self) -> bool {
        (0..self.list.len()).all(|service| self.key_failed(service))
    }

    pub fn key_changed(&self) {
        for service in &self.list {
            service.transport.key_changed();
        }
        lock(&self.route).retry_now();
    }

    /// What the settings window and the menu bar show.
    pub fn states(&self) -> Vec<AiServiceState> {
        let route = lock(&self.route);
        let last = route.last_answer();
        let state = |(service, AiService { id, .. }): (usize, &AiService<T>)| AiServiceState {
            id: id.clone(),
            trouble: route.trouble(service).map(|(failure, at)| AiTrouble {
                failure,
                at: milliseconds(at),
            }),
            answered_at: last
                .filter(|(last, _)| *last == service)
                .map(|(_, at)| milliseconds(at)),
        };
        self.list.iter().enumerate().map(state).collect()
    }

    /// Who gave an answer, or `None` when there is only one service that could.
    pub fn source(&self, service: usize) -> Option<AiSource> {
        let AiService { name, local, .. } = self.list.get(service)?;
        (self.list.len() > 1).then(|| AiSource {
            name: name.clone(),
            local: *local,
        })
    }

    /// The user asks for another try.
    pub fn retry_now(&self) {
        lock(&self.route).retry_now();
    }

    /// Whether no service is ready, but one will be soon. Until then nothing is sent.
    pub fn is_ready_soon(&self) -> bool {
        lock(&self.route).is_ready_soon(&[], Instant::now())
    }

    pub fn stop_loads(&self) {
        lock(&self.loads).abort_all();
    }

    fn next(&self, tried: Option<usize>) -> Option<usize> {
        lock(&self.route).next(tried, Instant::now())
    }

    fn answer_limit(&self, service: usize) -> Option<Duration> {
        lock(&self.route).answer_limit(service)
    }

    /// A small model explains its changes better one sentence at a time, and a single one fits into
    /// the short limit of a local service. The server keeps the long prompt in memory, so more
    /// requests take hardly more time.
    fn batches(&self, service: usize, config: &LlmConfig, missing: &[String]) -> Vec<Vec<String>> {
        let mut config = config.clone();
        if self.list[service].local {
            config.batch_size = 1;
        }
        batches(&config, missing.to_vec())
    }

    fn failed(self: &Arc<Self>, service: usize, failure: Failure) {
        let transport = self.list[service].transport.clone();
        let limited_for = transport.limited_for();
        let load = lock(&self.route).failed(service, failure, limited_for, Instant::now());
        if let Some(load) = load {
            let report = LoadReport {
                services: Arc::downgrade(self),
                load,
                // Stays when the task is stopped or panics.
                result: Err(Failure::Server),
                limited_for: None,
            };
            lock(&self.loads).spawn(async move {
                // Moves all of it, not only the fields below.
                let mut report = report;
                report.result = transport.load().await.map_err(|error| error.kind);
                report.limited_for = transport.limited_for();
            });
        }
    }

    /// Whether the same service gets the next batch after a failure.
    fn goes_on(&self, service: usize, failure: Failure, cut_off: bool) -> bool {
        if service + 1 == self.list.len() && !self.list[service].local {
            return cut_off;
        }
        failure == Failure::Response && lock(&self.route).is_ready(service, Instant::now())
    }
}

/// Tells the route how a load ended, also when it was stopped.
struct LoadReport<T> {
    services: Weak<AiServices<T>>,
    load: Load,
    result: Result<(), Failure>,
    limited_for: Option<Duration>,
}

impl<T> Drop for LoadReport<T> {
    fn drop(&mut self) {
        if let Some(services) = self.services.upgrade() {
            lock(&services.route).loaded(self.load, self.result, self.limited_for, Instant::now());
        }
    }
}

/// Sends nothing without a new confirmation from the permission of the running check, and nothing
/// to a local service that may pass it on to another computer.
pub struct GatedTransport<T> {
    services: Arc<AiServices<T>>,
    service: usize,
    /// Whether another service was tried before in this round.
    switched: bool,
    pub permission: Option<Arc<dyn SendPermission>>,
}

impl<T: ServiceTransport> GatedTransport<T> {
    async fn confirm(&self) -> anyhow::Result<()> {
        let confirmed = match &self.permission {
            Some(permission) if self.switched => permission.confirm_switch().await,
            Some(permission) => permission.confirm().await,
            None => false,
        };
        anyhow::ensure!(confirmed, NotConfirmed);
        Ok(())
    }
}

impl<T: ServiceTransport> LlmTransport for GatedTransport<T> {
    fn service(&self) -> usize {
        self.service
    }

    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        self.confirm().await?;
        let service = &self.services.list[self.service];
        let failure = |kind| Error {
            provider: service.provider,
            kind,
        };
        let confirm_local = async || -> anyhow::Result<()> {
            if service.transport.runs_elsewhere().await? {
                return Err(failure(Failure::Elsewhere).into());
            }
            self.confirm().await
        };
        let answer = async {
            if service.local {
                confirm_local().await?;
            }
            let result = service.transport.complete(system, user).await;
            // Not every server says that it does not know the format. It may even close the
            // connection.
            let may_be_format = |error| {
                matches!(
                    failure_of(error),
                    Some(Failure::Request | Failure::Server | Failure::Response | Failure::Offline)
                )
            };
            if service.local
                && result.as_ref().is_err_and(may_be_format)
                && service.transport.asks_for_json().await
            {
                confirm_local().await?;
                return service.transport.complete_without_json(system, user).await;
            }
            result
        };
        let result = match self.services.answer_limit(self.service) {
            Some(limit) => timeout(limit, answer)
                .await
                .unwrap_or_else(|_| Err(failure(Failure::Timeout).into())),
            None => answer.await,
        };
        match &result {
            Ok(_) => service.key_failed.store(false, Ordering::Relaxed),
            Err(error) if failure_of(error) == Some(Failure::Credentials) => {
                service.key_failed.store(true, Ordering::Relaxed);
            }
            Err(_) => {}
        }
        result
    }
}

pub fn failure_of(error: &anyhow::Error) -> Option<Failure> {
    error.downcast_ref::<Error>().map(|error| error.kind)
}

/// Why sentences have no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Not a failure. A new check may send them.
    Interrupted,
    /// Only keys were missing or refused.
    KeyFailed,
    Failed,
}

/// One try to get answers, in which each service gets the same text at most once.
struct Round<T> {
    services: Arc<AiServices<T>>,
    tried: Vec<usize>,
    failures: Vec<Failure>,
}

impl<T: ServiceTransport> Round<T> {
    fn new(transport: &GatedTransport<T>) -> Result<Self, Stop> {
        let services = transport.services.clone();
        // Nothing was sent, and the text waits before it asks again.
        if services.is_ready_soon() {
            return Err(Stop::Interrupted);
        }
        Ok(Self {
            services,
            tried: Vec::new(),
            failures: Vec::new(),
        })
    }

    /// Points `transport` to the next service that is ready.
    fn next(&mut self, transport: &mut GatedTransport<T>) -> Result<usize, Stop> {
        let Some(service) = self.services.next(self.tried.last().copied()) else {
            let is_ready_soon =
                || lock(&self.services.route).is_ready_soon(&self.tried, Instant::now());
            let all = |kind| self.failures.iter().all(|failure| *failure == kind);
            // Without a key nothing was checked, so the text can wait for a service that was left
            // out. Any other failure ends the wait, or the text could go around for ever.
            return Err(
                if all(Failure::Paused) || all(Failure::Credentials) && is_ready_soon() {
                    Stop::Interrupted
                } else if all(Failure::Credentials) && self.services.all_keys_failed() {
                    Stop::KeyFailed
                } else {
                    Stop::Failed
                },
            );
        };
        transport.service = service;
        transport.switched = !self.tried.is_empty();
        self.tried.push(service);
        Ok(service)
    }

    fn answered(&self, service: usize) {
        lock(&self.services.route).answered(service);
    }

    fn failed(&mut self, service: usize, error: &anyhow::Error) -> Result<Failure, Stop> {
        if error.is::<NotConfirmed>() {
            return Err(Stop::Interrupted);
        }
        // Any other error is about the text of the answer.
        let failure = failure_of(error).unwrap_or(Failure::Response);
        self.failures.push(failure);
        self.services.failed(service, failure);
        Ok(failure)
    }
}

/// Sends the `missing` sentences of `document` to the first service that is ready, and those that
/// it does not answer to the next one.
///
/// Calls `before` with each batch when it is next.
pub async fn check_missing<T: ServiceTransport>(
    checker: &mut LlmChecker<GatedTransport<T>>,
    document: &Document,
    mut missing: Vec<String>,
    before: impl Fn(&mut LlmChecker<GatedTransport<T>>, &[String]),
) -> Result<(), Stop> {
    let mut round = Round::new(checker.transport_mut())?;
    let services = round.services.clone();
    while !missing.is_empty() {
        let service = round.next(checker.transport_mut())?;
        for batch in services.batches(service, checker.config(), &missing) {
            before(checker, &batch);
            let Err(error) = checker.check_missing(batch).await else {
                round.answered(service);
                continue;
            };
            let failure = round.failed(service, &error)?;
            if !services.goes_on(service, failure, error.is::<AnswerCutOff>()) {
                break;
            }
        }
        let left = without_answer(&checker.lookup(document));
        missing.retain(|sentence| left.contains(sentence));
    }
    Ok(())
}

/// Asks for the other versions of `sentence` until a service answers. The rewriter keeps them.
pub async fn rewrite_sentence<T: ServiceTransport>(
    rewriter: &mut Rewriter<GatedTransport<T>>,
    sentence: &str,
) -> Result<(), Stop> {
    let mut round = Round::new(rewriter.transport_mut())?;
    loop {
        let service = match round.next(rewriter.transport_mut()) {
            // It would only be asked again and again, as when the only service is paused.
            Err(Stop::Interrupted) if !round.services.is_ready_soon() => return Err(Stop::Failed),
            next => next?,
        };
        match rewriter.rewrite(sentence).await {
            Ok(_) => {
                round.answered(service);
                return Ok(());
            }
            // The service works, so the sentence does not go to another one.
            Err(error) if error.is::<VersionsRefused>() => {
                round.answered(service);
                return Err(Stop::Failed);
            }
            Err(error) => round.failed(service, &error)?,
        };
    }
}

#[cfg(test)]
#[path = "ai_services_tests.rs"]
mod tests;
