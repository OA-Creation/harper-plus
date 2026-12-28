//! The AI services that are on, and what must be sure before one of them gets text.

use std::{
    sync::{
        Arc, Mutex as StdMutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use harper_ai_client::{Error, Failure, Provider};
use harper_llm::LlmTransport;
use tokio::{task::JoinSet, time::timeout};

use crate::ai_route::{AiRoute, Load};
use crate::config::AiServiceEntry;
use crate::llm_worker::{AiTransport, NotConfirmed, SendPermission, lock};

pub trait ServiceTransport: LlmTransport + 'static {
    /// Whether a server on this computer passes the text on to another one. An error means that it
    /// is not known. Sends no text of the user.
    fn runs_elsewhere(&self) -> impl Future<Output = Result<bool, Error>> + Send;

    /// Makes a server on this computer load its model. Sends no text of the user.
    fn load(&self) -> impl Future<Output = Result<(), Error>> + Send;

    /// How long the service still refuses requests because of a limit.
    fn limited_for(&self) -> Option<Duration>;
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
            permission: None,
        }
    }

    pub fn stop_loads(&self) {
        lock(&self.loads).abort_all();
    }

    fn answer_limit(&self, service: usize) -> Option<Duration> {
        lock(&self.route).answer_limit(service)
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
    pub permission: Option<Arc<dyn SendPermission>>,
}

impl<T: ServiceTransport> GatedTransport<T> {
    async fn confirm(&self) -> anyhow::Result<()> {
        let confirmed = match &self.permission {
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

#[cfg(test)]
#[path = "ai_services_tests.rs"]
mod tests;
