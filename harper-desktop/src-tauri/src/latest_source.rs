//! The input source reported by the watcher process, readable at any time from any thread.
use std::{
    sync::{Mutex, PoisonError, mpsc::Receiver},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// The watcher's line for a source that it started to read at `read_at`.
pub fn report(id: &str, read_at: SystemTime) -> String {
    let read_at = read_at.duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{} {id}", read_at.as_millis())
}

/// The source in a report, unless macOS named none or it was read more than `max_age` before `now`.
/// A process that was stuck may deliver a source that the user has left since.
fn reported_source(report: &str, now: SystemTime, max_age: Duration) -> Option<String> {
    let (read_at, id) = report.split_once(' ')?;
    let read_at = UNIX_EPOCH.checked_add(Duration::from_millis(read_at.parse().ok()?))?;
    let age = now.duration_since(read_at).ok()?;
    (age <= max_age && !id.is_empty()).then(|| id.to_owned())
}

/// Empty until the watcher reports a source, and again when it ends or falls silent.
pub struct LatestSource(Mutex<Option<String>>);

impl LatestSource {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn set(&self, id: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = id;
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
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_deref()
            == Some(id)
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
    use std::{sync::mpsc::channel, thread, time::Instant};

    const ABC: &str = "com.apple.keylayout.ABC";
    const WECHAT: &str = "com.tencent.inputmethod.wetype";
    const LONG: Duration = Duration::from_secs(600);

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
        latest.set(Some(ABC.to_owned()));
        assert_eq!(confirm(&latest, ABC).as_deref(), Some(ABC));
        latest.set(Some(WECHAT.to_owned()));
        assert_eq!(confirm(&latest, ABC), None);
        assert_eq!(latest.confirm(None), None);
    }

    fn wait_for(latest: &LatestSource, id: Option<&str>) {
        let start = Instant::now();
        while latest.0.lock().unwrap().as_deref() != id {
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
            reported_source(&report(ABC, read_at), now, max_age)
        };
        assert_eq!(after(0).as_deref(), Some(ABC));
        assert_eq!(after(3).as_deref(), Some(ABC));
        assert_eq!(after(4), None);
        // The clock was set back in between, so the age is unknown.
        let earlier = read_at - Duration::from_secs(1);
        assert_eq!(
            reported_source(&report(ABC, read_at), earlier, max_age),
            None
        );
        for broken in ["", ABC, "soon com.apple.keylayout.ABC", "1000000000 "] {
            assert_eq!(reported_source(broken, read_at, max_age), None);
        }
    }
}
