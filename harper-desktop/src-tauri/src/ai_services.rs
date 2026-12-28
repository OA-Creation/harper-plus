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
use harper_llm::{AnswerCutOff, LlmChecker, LlmConfig, LlmTransport, batches};
use tokio::{task::JoinSet, time::timeout};

use crate::ai_route::{AiRoute, Load};
use crate::config::AiServiceEntry;
use crate::llm_worker::{AiTransport, NotConfirmed, SendPermission, lock, without_answer};

pub trait ServiceTransport: LlmTransport + 'static {
    /// Whether a server on this computer passes the text on to another one. An error means that it
    /// is not known. Sends no text of the user.
    fn runs_elsewhere(&self) -> impl Future<Output = Result<bool, Error>> + Send;

    /// Makes a server on this computer load its model. Sends no text of the user.
    fn load(&self) -> impl Future<Output = Result<(), Error>> + Send;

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

    fn limited_for(&self) -> Option<Duration> {
        self.0.limited_for()
    }

    fn key_changed(&self) {
        self.0.key_changed();
    }
}

struct AiService<T> {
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

    pub fn stop_loads(&self) {
        lock(&self.loads).abort_all();
    }

    fn next(&self, tried: Option<usize>) -> Option<usize> {
        lock(&self.route).next(tried, Instant::now())
    }

    fn answer_limit(&self, service: usize) -> Option<Duration> {
        lock(&self.route).answer_limit(service)
    }

    /// One sentence at a time fits into the short limit of a local service.
    fn batches(&self, service: usize, config: &LlmConfig, missing: &[String]) -> Vec<Vec<String>> {
        let mut config = config.clone();
        if self.answer_limit(service).is_some() {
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
        if service + 1 == self.list.len() {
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
    async fn complete(&self, system: &str, user: &str) -> anyhow::Result<String> {
        self.confirm().await?;
        let service = &self.services.list[self.service];
        let failure = |kind| Error {
            provider: service.provider,
            kind,
        };
        let answer = async {
            if service.local {
                if service.transport.runs_elsewhere().await? {
                    return Err(failure(Failure::Elsewhere).into());
                }
                self.confirm().await?;
            }
            service.transport.complete(system, user).await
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

/// Sends the `missing` sentences of `document` to the first service that is ready, and those that
/// it does not answer to the next one. Each service gets a sentence at most once.
///
/// Calls `before` with each batch when it is next.
pub async fn check_missing<T: ServiceTransport>(
    checker: &mut LlmChecker<GatedTransport<T>>,
    document: &Document,
    mut missing: Vec<String>,
    before: impl Fn(&mut LlmChecker<GatedTransport<T>>, &[String]),
) -> Result<(), Stop> {
    let services = checker.transport_mut().services.clone();
    let is_ready_soon =
        |tried: &[usize]| lock(&services.route).is_ready_soon(tried, Instant::now());
    // Nothing was sent, and the text waits before it asks again.
    if is_ready_soon(&[]) {
        return Err(Stop::Interrupted);
    }
    let mut failures = Vec::new();
    let mut tried = Vec::new();
    while !missing.is_empty() {
        let Some(service) = services.next(tried.last().copied()) else {
            let all = |kind| failures.iter().all(|failure| *failure == kind);
            // Without a key nothing was checked, so the text can wait for a service that was left
            // out. Any other failure ends the wait, or the text could go around for ever.
            return Err(
                if all(Failure::Paused) || all(Failure::Credentials) && is_ready_soon(&tried) {
                    Stop::Interrupted
                } else if all(Failure::Credentials) && services.all_keys_failed() {
                    Stop::KeyFailed
                } else {
                    Stop::Failed
                },
            );
        };
        let transport = checker.transport_mut();
        transport.service = service;
        transport.switched = !tried.is_empty();
        tried.push(service);
        for batch in services.batches(service, checker.config(), &missing) {
            before(checker, &batch);
            let Err(error) = checker.check_missing(batch).await else {
                lock(&services.route).answered(service);
                continue;
            };
            if error.is::<NotConfirmed>() {
                return Err(Stop::Interrupted);
            }
            // Any other error is about the text of the answer.
            let failure = failure_of(&error).unwrap_or(Failure::Response);
            failures.push(failure);
            services.failed(service, failure);
            if !services.goes_on(service, failure, error.is::<AnswerCutOff>()) {
                break;
            }
        }
        let left = without_answer(&checker.lookup(document));
        missing.retain(|sentence| left.contains(sentence));
    }
    Ok(())
}

#[cfg(test)]
#[path = "ai_services_tests.rs"]
mod tests;
