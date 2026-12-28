//! The input source reported by the watcher process, readable at any time from any thread.
use std::{
    sync::{Mutex, MutexGuard, PoisonError, mpsc::Receiver},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;

/// macOS tells the watcher about a switch 20 to 30 milliseconds later.
const SWITCH_DELAY: Duration = Duration::from_millis(100);

/// The watcher's line for a source that it started to read at `read_at`.
pub fn report(id: &str, read_at: SystemTime) -> String {
    let read_at = read_at.duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{} {id}", read_at.as_micros())
}

struct Reading {
    id: String,
    read_at: SystemTime,
    /// Keeps an older reading from counting as new after the clock was set back.
    received: Instant,
}

/// The source in a report, unless macOS named none or it was read more than `max_age` before `now`.
/// A process that was stuck may deliver a source that the user has left since.
fn reported_source(report: &str, now: SystemTime, max_age: Duration) -> Option<Reading> {
    let (read_at, id) = report.split_once(' ')?;
    let read_at = UNIX_EPOCH.checked_add(Duration::from_micros(read_at.parse().ok()?))?;
    let age = now.duration_since(read_at).ok()?;
    (age <= max_age && !id.is_empty()).then(|| Reading {
        id: id.to_owned(),
        read_at,
        received: Instant::now(),
    })
}

/// Empty until the watcher reports a source, and again when it ends or falls silent.
pub struct LatestSource {
    reading: Mutex<Option<Reading>>,
    changed: Notify,
}

impl LatestSource {
    pub const fn new() -> Self {
        Self {
            reading: Mutex::new(None),
            changed: Notify::const_new(),
        }
    }

    fn reading(&self) -> MutexGuard<'_, Option<Reading>> {
        self.reading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, reading: Option<Reading>) {
        *self.reading() = reading;
        self.changed.notify_waiters();
    }

    /// Follows the watcher's reports until they end or none arrives for `give_up`. The watcher
    /// repeats its report regularly, so after `silence` its last one no longer counts, but a slow
    /// watcher is believed again as soon as it reports a source that it has just read.
    pub fn follow(&self, reports: Receiver<String>, silence: Duration, give_up: Duration) {
        loop {
            let report = reports.recv_timeout(silence).or_else(|_| {
                self.set(None);
                reports.recv_timeout(give_up.saturating_sub(silence))
            });
            let Ok(report) = report else { return };
            self.set(reported_source(&report, SystemTime::now(), silence));
        }
    }

    pub fn is(&self, id: &str) -> bool {
        self.reading()
            .as_ref()
            .is_some_and(|reading| reading.id == id)
    }

    /// Asks the watcher with `ask` and returns whether the source is `id`. Waits first, so that the
    /// answer includes a switch from just before this call. Returns false if there is no answer
    /// within `limit`.
    pub async fn ask(&self, id: &str, ask: impl FnOnce(), limit: Duration) -> bool {
        tokio::time::sleep(SWITCH_DELAY).await;
        let asked = (SystemTime::now(), Instant::now());
        ask();
        self.confirm_new(id, asked, limit).await
    }

    /// Waits for a source that was read and received after `asked`, and returns whether it is `id`.
    /// Returns false if there is none within `limit`.
    async fn confirm_new(&self, id: &str, asked: (SystemTime, Instant), limit: Duration) -> bool {
        let answer = async {
            loop {
                let changed = self.changed.notified();
                if let Some(reading) = &*self.reading()
                    && reading.read_at >= asked.0
                    && reading.received >= asked.1
                {
                    return reading.id == id;
                }
                changed.await;
            }
        };
        tokio::time::timeout(limit, answer).await.unwrap_or(false)
    }

    /// Returns `local` only if the watcher agrees. This process may see a switch later than the
    /// watcher, or the other way around, and a source that is in doubt allows nothing.
    pub fn confirm(&self, local: Option<String>) -> Option<String> {
        local.filter(|id| self.is(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc::channel, thread};

    const ABC: &str = "com.apple.keylayout.ABC";
    const WECHAT: &str = "com.tencent.inputmethod.wetype";
    const LONG: Duration = Duration::from_secs(600);

    fn reading(id: &str) -> Reading {
        Reading {
            id: id.to_owned(),
            read_at: SystemTime::now(),
            received: Instant::now(),
        }
    }

    fn confirm(latest: &LatestSource, local: &str) -> Option<String> {
        latest.confirm(Some(local.to_owned()))
    }

    #[test]
    fn nothing_is_confirmed_before_the_first_report() {
        let latest = LatestSource::new();
        assert_eq!(confirm(&latest, ABC), None);
        assert_eq!(latest.confirm(None), None);
    }

    #[test]
    fn a_stale_local_source_is_not_confirmed() {
        let latest = LatestSource::new();
        latest.set(Some(reading(ABC)));
        assert_eq!(confirm(&latest, ABC).as_deref(), Some(ABC));
        latest.set(Some(reading(WECHAT)));
        assert_eq!(confirm(&latest, ABC), None);
        assert_eq!(latest.confirm(None), None);
    }

    fn wait_for(latest: &LatestSource, id: Option<&str>) {
        let start = Instant::now();
        while latest.reading().as_ref().map(|reading| reading.id.as_str()) != id {
            assert!(start.elapsed() < Duration::from_secs(60), "never {id:?}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn every_report_counts_at_once_and_the_end_of_the_watcher_clears_it() {
        let latest = LatestSource::new();
        let (sender, reports) = channel();
        thread::scope(|scope| {
            scope.spawn(|| latest.follow(reports, LONG, LONG));
            // The watcher sends an empty report when macOS names no source.
            for id in [ABC, WECHAT, "", ABC] {
                sender.send(report(id, SystemTime::now())).unwrap();
                wait_for(&latest, (!id.is_empty()).then_some(id));
            }
            drop(sender);
        });
        assert_eq!(confirm(&latest, ABC), None);
    }

    #[test]
    fn a_silent_watcher_is_given_up_and_its_last_report_is_cleared() {
        let latest = LatestSource::new();
        let (sender, reports) = channel();
        sender.send(report(ABC, SystemTime::now())).unwrap();
        // Returns although the watcher, which holds the sender, is still there.
        latest.follow(
            reports,
            Duration::from_millis(50),
            Duration::from_millis(100),
        );
        assert_eq!(confirm(&latest, ABC), None);

        let (replacement, reports) = channel();
        thread::scope(|scope| {
            scope.spawn(|| latest.follow(reports, LONG, LONG));
            replacement.send(report(ABC, SystemTime::now())).unwrap();
            wait_for(&latest, Some(ABC));
            drop(replacement);
        });
        drop(sender);
    }

    #[test]
    fn a_slow_watcher_counts_again_once_it_reports_a_new_reading() {
        let latest = LatestSource::new();
        let (sender, reports) = channel();
        let silence = Duration::from_secs(2);
        thread::scope(|scope| {
            scope.spawn(|| latest.follow(reports, silence, LONG));
            sender.send(report(ABC, SystemTime::now())).unwrap();
            wait_for(&latest, Some(ABC));
            wait_for(&latest, None);
            // Read before the silence, but delivered after it.
            let before = SystemTime::now() - silence * 2;
            sender.send(report(ABC, before)).unwrap();
            sender.send(report(WECHAT, SystemTime::now())).unwrap();
            wait_for(&latest, Some(WECHAT));
            drop(sender);
        });
    }

    #[test]
    fn an_old_report_revokes_the_source_instead_of_naming_it() {
        let latest = LatestSource::new();
        let (sender, reports) = channel();
        thread::scope(|scope| {
            scope.spawn(|| latest.follow(reports, LONG, LONG));
            sender.send(report(ABC, SystemTime::now())).unwrap();
            wait_for(&latest, Some(ABC));
            sender
                .send(report(ABC, SystemTime::now() - LONG * 2))
                .unwrap();
            wait_for(&latest, None);
            assert_eq!(confirm(&latest, ABC), None);
            assert!(!latest.is(ABC));
            drop(sender);
        });
    }

    #[test]
    fn a_report_counts_only_for_a_short_time_after_the_reading() {
        let max_age = Duration::from_secs(3);
        let read_at = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let after = |seconds| {
            let now = read_at + Duration::from_secs(seconds);
            reported_source(&report(ABC, read_at), now, max_age).map(|reading| reading.id)
        };
        assert_eq!(after(0).as_deref(), Some(ABC));
        assert_eq!(after(3).as_deref(), Some(ABC));
        assert_eq!(after(4), None);
        // The clock was set back in between, so the age is unknown.
        let earlier = read_at - Duration::from_secs(1);
        assert!(reported_source(&report(ABC, read_at), earlier, max_age).is_none());
        for broken in ["", ABC, "soon com.apple.keylayout.ABC", "1000000000 "] {
            assert!(reported_source(broken, read_at, max_age).is_none());
        }
    }

    #[tokio::test]
    async fn the_answer_includes_a_switch_from_just_before_the_question() {
        for (id, confirmed) in [(ABC, true), (WECHAT, false)] {
            let latest = LatestSource::new();
            latest.set(Some(reading(ABC)));
            let start = Instant::now();
            let ask = || {
                assert!(start.elapsed() >= SWITCH_DELAY);
                latest.set(Some(reading(id)));
            };
            assert_eq!(latest.ask(ABC, ask, LONG).await, confirmed);
        }
    }

    #[tokio::test]
    async fn a_report_from_before_the_question_does_not_answer_it() {
        let latest = LatestSource::new();
        let early = async {
            tokio::task::yield_now().await;
            latest.set(Some(reading(ABC)));
        };
        let (confirmed, ()) =
            tokio::join!(latest.ask(ABC, || {}, Duration::from_millis(50)), early);
        assert!(!confirmed);
    }

    #[tokio::test]
    async fn an_old_reading_does_not_answer_after_the_clock_was_set_back() {
        let latest = LatestSource::new();
        latest.set(Some(Reading {
            read_at: SystemTime::now() + LONG,
            ..reading(ABC)
        }));
        let short = Duration::from_millis(50);
        assert!(!latest.ask(ABC, || {}, short).await);
    }

    #[tokio::test]
    async fn only_a_source_read_after_the_request_confirms() {
        let latest = LatestSource::new();
        latest.set(Some(reading(ABC)));
        let asked_at = SystemTime::now() + Duration::from_secs(1);
        let asked = (asked_at, Instant::now());
        let short = Duration::from_millis(50);
        assert!(latest.is(ABC));
        assert!(!latest.confirm_new(ABC, asked, short).await);

        for (id, confirmed) in [(ABC, true), (WECHAT, false)] {
            let answer = async {
                tokio::task::yield_now().await;
                // Unknown, then still the old reading, then the answer.
                latest.set(None);
                tokio::task::yield_now().await;
                latest.set(Some(reading(ABC)));
                tokio::task::yield_now().await;
                latest.set(Some(Reading {
                    id: id.to_owned(),
                    read_at: asked_at,
                    received: Instant::now(),
                }));
            };
            let (result, ()) = tokio::join!(latest.confirm_new(ABC, asked, LONG), answer);
            assert_eq!(result, confirmed);
            latest.set(None);
        }
    }
}
