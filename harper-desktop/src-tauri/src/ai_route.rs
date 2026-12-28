//! Decides which AI service gets a sentence, and when a service that failed is tried again.
//!
//! It sends nothing itself. Callers go through [`AiRoute::next`] until a service answers, report
//! each result, and load a model when [`AiRoute::failed`] asks for it.

use harper_ai_client::Failure;
use std::time::{Duration, Instant, SystemTime};

/// A local service gets this long when another service can answer instead.
pub const ANSWER_LIMIT: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(20)
};
const SOON: Duration = Duration::from_secs(30);
const LATER: Duration = Duration::from_secs(600);
/// A text waits for a service that is ready again within this time.
const SOON_ENOUGH: Duration = Duration::from_secs(120);
/// Servers can unload a model that was not used for longer than this.
const STAYS_LOADED: Duration = Duration::from_secs(240);
/// Answers that Harper cannot read before the service is left alone for a while.
const MAX_UNREADABLE: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pause {
    Until(Instant),
    /// Until [`AiRoute::loaded`] says how the load with this number ended.
    Loading(u64),
}

#[derive(Debug, Default)]
struct ServiceState {
    local: bool,
    pause: Option<Pause>,
    /// Why it failed last, until it answers again.
    problem: Option<(Failure, SystemTime)>,
    unreadable: u32,
    /// When its model was loaded because it was too slow, if it has neither answered nor paused
    /// since.
    loaded: Option<Instant>,
}

impl ServiceState {
    fn wait(&mut self, wait: Duration, now: Instant) {
        self.pause = Some(Pause::Until(now + wait));
        self.unreadable = 0;
        // The server may unload the model or restart in the meantime.
        self.loaded = None;
    }
}

/// How long to leave a service alone after a failure.
fn wait(failure: Failure, limited_for: Option<Duration>) -> Duration {
    match failure {
        Failure::Timeout | Failure::Offline | Failure::Server => SOON,
        Failure::RateLimit | Failure::Paused => limited_for.unwrap_or(SOON),
        Failure::Credentials
        | Failure::Permission
        | Failure::Request
        | Failure::NotFound
        | Failure::Balance
        | Failure::Response
        | Failure::Elsewhere => LATER,
    }
}

/// A request to load the model of a service. See [`AiRoute::loaded`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Load {
    pub service: usize,
    number: u64,
}

/// The services that are on, in the order Harper tries them, named by their place in it.
#[derive(Debug)]
pub struct AiRoute {
    services: Vec<ServiceState>,
    last_answer: Option<(usize, SystemTime)>,
    loads: u64,
}

impl AiRoute {
    /// Takes whether each service is on this computer.
    pub fn new(services: impl IntoIterator<Item = bool>) -> Self {
        Self {
            services: services
                .into_iter()
                .map(|local| ServiceState {
                    local,
                    ..ServiceState::default()
                })
                .collect(),
            last_answer: None,
            loads: 0,
        }
    }

    /// How long a service may take to answer. `None` leaves it to the service's own limit.
    pub fn answer_limit(&self, service: usize) -> Option<Duration> {
        (self.services[service].local && service + 1 < self.services.len()).then_some(ANSWER_LIMIT)
    }

    /// The first service that may get a sentence, after the last one `tried` for it.
    ///
    /// When all of them are paused, the first one is tried all the same: a new text is worth one
    /// request, as it is with a single service.
    pub fn next(&self, tried: Option<usize>, now: Instant) -> Option<usize> {
        let start = tried.map_or(0, |tried| tried + 1);
        let ready = (start..self.services.len()).find(|service| self.is_ready(*service, now));
        ready.or_else(|| (tried.is_none() && !self.services.is_empty()).then_some(0))
    }

    pub fn is_ready(&self, service: usize, now: Instant) -> bool {
        match self.services[service].pause {
            None => true,
            Some(Pause::Until(until)) => until <= now,
            Some(Pause::Loading(_)) => false,
        }
    }

    /// Whether no service is ready, but one that was not `tried` will be soon.
    pub fn is_ready_soon(&self, tried: &[usize], now: Instant) -> bool {
        let mut all = 0..self.services.len();
        self.services.len() > 1
            && all.clone().all(|service| !self.is_ready(service, now))
            && all.any(|service| {
                !tried.contains(&service)
                    && match self.services[service].pause {
                        Some(Pause::Until(until)) => until <= now + SOON_ENOUGH,
                        _ => true,
                    }
            })
    }

    pub fn answered(&mut self, service: usize) {
        self.services[service] = ServiceState {
            local: self.services[service].local,
            ..ServiceState::default()
        };
        self.last_answer = Some((service, SystemTime::now()));
    }

    /// Notes a failure. `limited_for` is how long the service refuses requests, if it said so.
    /// The caller must load the model in the background if this returns a [`Load`].
    #[must_use]
    pub fn failed(
        &mut self,
        service: usize,
        failure: Failure,
        limited_for: Option<Duration>,
        now: Instant,
    ) -> Option<Load> {
        let can_load = self.answer_limit(service).is_some();
        let state = &mut self.services[service];
        state.problem = Some((failure, SystemTime::now()));
        if failure == Failure::Response && state.unreadable + 1 < MAX_UNREADABLE {
            state.unreadable += 1;
            state.pause = None;
            return None;
        }
        if failure == Failure::Timeout && can_load {
            if matches!(state.pause, Some(Pause::Loading(_))) {
                return None;
            }
            // A cancelled request stops the server from loading its model, so loading it needs a
            // request of its own. A model that has just been loaded is slow for another reason.
            if state
                .loaded
                .is_none_or(|loaded| now >= loaded + STAYS_LOADED)
            {
                self.loads += 1;
                state.pause = Some(Pause::Loading(self.loads));
                return Some(Load {
                    service,
                    number: self.loads,
                });
            }
        }
        let slow = failure == Failure::Timeout && can_load;
        state.wait(
            if slow {
                LATER
            } else {
                wait(failure, limited_for)
            },
            now,
        );
        None
    }

    /// Must follow every [`Load`], also when it was cancelled.
    pub fn loaded(
        &mut self,
        load: Load,
        result: Result<(), Failure>,
        limited_for: Option<Duration>,
        now: Instant,
    ) {
        let state = &mut self.services[load.service];
        if state.pause != Some(Pause::Loading(load.number)) {
            return;
        }
        match result {
            Ok(()) => {
                state.pause = None;
                state.loaded = Some(now);
            }
            Err(failure) => {
                state.problem = Some((failure, SystemTime::now()));
                let wait = match failure {
                    Failure::Timeout | Failure::Response => LATER,
                    _ => wait(failure, limited_for),
                };
                state.wait(wait, now);
            }
        }
    }

    /// Makes every service ready again, because the user asks for it or changed a key.
    pub fn retry_now(&mut self) {
        for state in &mut self.services {
            if !matches!(state.pause, Some(Pause::Loading(_))) {
                state.pause = None;
                state.unreadable = 0;
            }
        }
    }

    /// Why another service is used instead of this one, and since when. It lasts until the service
    /// answers, or until its model is loaded or the user asks to try again.
    pub fn trouble(&self, service: usize) -> Option<(Failure, SystemTime)> {
        let state = &self.services[service];
        state.problem.filter(|_| state.pause.is_some())
    }

    /// The service that gave the last answer, and when.
    pub fn last_answer(&self) -> Option<(usize, SystemTime)> {
        self.last_answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: usize = 0;
    const CLOUD: usize = 1;

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    fn trouble(route: &AiRoute, service: usize) -> Option<Failure> {
        route.trouble(service).map(|(failure, _)| failure)
    }

    /// Fails a service without expecting it to load a model.
    fn fail(route: &mut AiRoute, service: usize, failure: Failure, now: Instant) {
        assert_eq!(route.failed(service, failure, None, now), None);
    }

    #[test]
    fn services_are_tried_in_order_and_only_once() {
        let now = Instant::now();
        let route = AiRoute::new([true, true, false]);
        assert_eq!(route.next(None, now), Some(0));
        assert_eq!(route.next(Some(0), now), Some(1));
        assert_eq!(route.next(Some(1), now), Some(2));
        assert_eq!(route.next(Some(2), now), None);
        assert_eq!(AiRoute::new([]).next(None, now), None);
    }

    #[test]
    fn each_failure_has_its_pause() {
        for (failure, seconds) in [
            (Failure::Offline, 30),
            (Failure::Server, 30),
            (Failure::RateLimit, 30),
            (Failure::Paused, 30),
            (Failure::Credentials, 600),
            (Failure::Permission, 600),
            (Failure::Request, 600),
            (Failure::NotFound, 600),
            (Failure::Balance, 600),
        ] {
            let now = Instant::now();
            let mut route = AiRoute::new([true, false]);
            fail(&mut route, LOCAL, failure, now);
            assert_eq!(trouble(&route, LOCAL), Some(failure));
            assert_eq!(route.next(Some(LOCAL), now), Some(CLOUD));
            let before = after(now, seconds - 1);
            assert_eq!(route.next(None, before), Some(CLOUD), "{failure:?}");
            assert_eq!(route.next(None, after(now, seconds)), Some(LOCAL));
        }
    }

    #[test]
    fn a_rate_limit_lasts_as_long_as_the_service_says() {
        let now = Instant::now();
        let mut route = AiRoute::new([false, false]);
        let limit = Some(Duration::from_secs(90));
        assert_eq!(route.failed(0, Failure::RateLimit, limit, now), None);
        assert_eq!(route.next(None, after(now, 89)), Some(1));
        assert_eq!(route.next(None, after(now, 90)), Some(0));
    }

    fn time_out(route: &mut AiRoute, now: Instant) -> Load {
        route.failed(LOCAL, Failure::Timeout, None, now).unwrap()
    }

    #[test]
    fn a_slow_local_model_is_loaded_and_tried_again() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        let load = time_out(&mut route, now);
        fail(&mut route, LOCAL, Failure::Timeout, now);
        assert_eq!(route.next(None, after(now, 9999)), Some(CLOUD));
        route.answered(CLOUD);
        assert_eq!(trouble(&route, LOCAL), Some(Failure::Timeout));

        route.loaded(load, Ok(()), None, now);
        assert_eq!(trouble(&route, LOCAL), None);
        assert_eq!(route.next(None, now), Some(LOCAL));
        route.answered(LOCAL);
        assert_eq!(route.last_answer().unwrap().0, LOCAL);
        assert_eq!(trouble(&route, LOCAL), None);
        time_out(&mut route, now);
    }

    #[test]
    fn a_loaded_model_that_stays_slow_waits_before_it_is_loaded_again() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        let load = time_out(&mut route, now);
        route.loaded(load, Ok(()), None, now);
        fail(&mut route, LOCAL, Failure::Timeout, now);
        assert_eq!(route.next(None, after(now, 599)), Some(CLOUD));
        assert_eq!(route.next(None, after(now, 600)), Some(LOCAL));
        time_out(&mut route, after(now, 600));
    }

    #[test]
    fn a_model_that_was_unloaded_while_idle_is_loaded_again() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        let load = time_out(&mut route, now);
        route.loaded(load, Ok(()), None, now);
        time_out(&mut route, now + STAYS_LOADED);
    }

    #[test]
    fn a_server_that_restarts_loads_its_model_again() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        let load = time_out(&mut route, now);
        route.loaded(load, Ok(()), None, now);
        fail(&mut route, LOCAL, Failure::Offline, now);
        time_out(&mut route, after(now, 30));
    }

    #[test]
    fn a_model_that_does_not_load_waits() {
        for (failure, limit, seconds) in [
            (Failure::Offline, None, 30),
            (Failure::Server, None, 30),
            (Failure::RateLimit, Some(90), 90),
            (Failure::NotFound, None, 600),
            (Failure::Timeout, None, 600),
        ] {
            let now = Instant::now();
            let mut route = AiRoute::new([true, false]);
            let load = time_out(&mut route, now);
            let limit = limit.map(Duration::from_secs);
            route.loaded(load, Err(failure), limit, now);
            assert_eq!(route.next(None, after(now, seconds - 1)), Some(CLOUD));
            assert_eq!(route.next(None, after(now, seconds)), Some(LOCAL));
            time_out(&mut route, after(now, seconds));
        }
    }

    #[test]
    fn a_late_load_does_not_end_a_newer_pause() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        let old = time_out(&mut route, now);
        route.answered(LOCAL);
        let new = time_out(&mut route, now);
        for result in [Ok(()), Err(Failure::Timeout)] {
            route.loaded(old, result, None, now);
            assert_eq!(route.next(None, after(now, 9999)), Some(CLOUD));
        }
        fail(&mut route, LOCAL, Failure::Offline, now);
        route.loaded(new, Ok(()), None, now);
        assert_eq!(route.next(None, now), Some(CLOUD));
    }

    #[test]
    fn only_a_local_service_with_another_behind_it_is_hurried() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, true, false]);
        assert_eq!(route.answer_limit(0), Some(ANSWER_LIMIT));
        assert_eq!(route.answer_limit(1), Some(ANSWER_LIMIT));
        assert_eq!(route.answer_limit(2), None);
        fail(&mut route, 2, Failure::Timeout, now);

        let mut alone = AiRoute::new([true]);
        assert_eq!(alone.answer_limit(LOCAL), None);
        fail(&mut alone, LOCAL, Failure::Timeout, now);
    }

    #[test]
    fn an_unreadable_answer_counts_only_for_its_sentence() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        for _ in 0..2 {
            fail(&mut route, LOCAL, Failure::Response, now);
            assert_eq!(trouble(&route, LOCAL), None);
            assert_eq!(route.next(Some(LOCAL), now), Some(CLOUD));
            assert_eq!(route.next(None, now), Some(LOCAL));
        }
        route.answered(LOCAL);
        for _ in 0..3 {
            assert_eq!(route.next(None, now), Some(LOCAL));
            fail(&mut route, LOCAL, Failure::Response, now);
        }
        assert_eq!(route.next(None, after(now, 599)), Some(CLOUD));
        assert_eq!(route.next(None, after(now, 600)), Some(LOCAL));
    }

    #[test]
    fn when_all_are_paused_a_new_text_gets_one_request() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        fail(&mut route, LOCAL, Failure::Offline, now);
        fail(&mut route, CLOUD, Failure::Credentials, now);
        assert_eq!(route.next(None, now), Some(LOCAL));
        assert_eq!(route.next(Some(LOCAL), now), None);
    }

    #[test]
    fn a_text_waits_only_for_a_short_pause_or_a_load() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, false]);
        fail(&mut route, CLOUD, Failure::Credentials, now);
        assert!(!route.is_ready_soon(&[], now));
        let load = time_out(&mut route, now);
        assert!(route.is_ready_soon(&[], now));
        assert!(!route.is_ready_soon(&[LOCAL], now));
        route.loaded(load, Err(Failure::Timeout), None, now);
        assert!(!route.is_ready_soon(&[], now));
        assert!(route.is_ready_soon(&[], after(now, 480)));

        let mut alone = AiRoute::new([false]);
        fail(&mut alone, 0, Failure::Offline, now);
        assert!(!alone.is_ready_soon(&[], now));
    }

    #[test]
    fn the_user_can_ask_to_try_again() {
        let now = Instant::now();
        let mut route = AiRoute::new([true, true, false]);
        fail(&mut route, 0, Failure::Credentials, now);
        assert!(route.failed(1, Failure::Timeout, None, now).is_some());
        route.retry_now();
        assert_eq!(trouble(&route, 0), None);
        assert_eq!(trouble(&route, 1), Some(Failure::Timeout));
        assert_eq!(route.next(None, now), Some(0));
        assert_eq!(route.next(Some(0), now), Some(2));
    }
}
