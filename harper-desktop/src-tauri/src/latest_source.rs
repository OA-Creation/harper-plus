//! The input source reported by the watcher process, readable at any time from any thread.
use std::{
    sync::{Mutex, PoisonError, mpsc::Receiver},
    time::Duration,
};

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
    /// watcher is believed again as soon as it reports.
    pub fn follow(&self, reports: Receiver<String>, silence: Duration, give_up: Duration) {
        loop {
            let report = reports.recv_timeout(silence).or_else(|_| {
                self.set(None);
                reports.recv_timeout(give_up.saturating_sub(silence))
            });
            let Ok(id) = report else { return };
            self.set((!id.is_empty()).then_some(id));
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
                sender.send(id.to_owned()).unwrap();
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
        sender.send(ABC.to_owned()).unwrap();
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
            replacement.send(ABC.to_owned()).unwrap();
            wait_for(&latest, Some(ABC));
            drop(replacement);
        });
        drop(sender);
    }

    #[test]
    fn a_slow_watcher_counts_again_once_it_reports() {
        let latest = LatestSource::new();
        let (sender, reports) = channel();
        thread::scope(|scope| {
            scope.spawn(|| latest.follow(reports, Duration::from_secs(2), LONG));
            sender.send(ABC.to_owned()).unwrap();
            wait_for(&latest, Some(ABC));
            wait_for(&latest, None);
            sender.send(WECHAT.to_owned()).unwrap();
            wait_for(&latest, Some(WECHAT));
            drop(sender);
        });
    }
}
