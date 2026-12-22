//! The input source reported by the watcher process, readable at any time from any thread.
use std::{
    io::BufRead,
    sync::{Mutex, PoisonError},
};

/// Empty until the watcher reports a source, and again when it ends.
pub struct LatestSource(Mutex<Option<String>>);

impl LatestSource {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }

    fn set(&self, id: Option<String>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = id;
    }

    /// Follows the watcher's output, one source per line, until it ends.
    pub fn follow(&self, output: impl BufRead) {
        for line in output.lines() {
            let Ok(id) = line else { break };
            self.set((!id.is_empty()).then_some(id));
        }
        self.set(None);
    }

    /// Returns `local` only if the watcher agrees. This process may see a switch later than the
    /// watcher, or the other way around, and a source that is in doubt allows nothing.
    pub fn confirm(&self, local: Option<String>) -> Option<String> {
        let latest = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        local.filter(|id| latest.as_ref() == Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    const ABC: &str = "com.apple.keylayout.ABC";
    const WECHAT: &str = "com.tencent.inputmethod.wetype";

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

    /// Yields one report per read, and checks what the previous one changed.
    struct Reports<'a>(&'a LatestSource, Vec<(&'static str, Option<&'static str>)>);

    impl Read for Reports<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let (report, before) = self.1.remove(0);
            assert_eq!(self.0.0.lock().unwrap().as_deref(), before);
            buffer[..report.len()].copy_from_slice(report.as_bytes());
            Ok(report.len())
        }
    }

    #[test]
    fn every_report_counts_at_once_and_the_end_of_the_watcher_clears_it() {
        let latest = LatestSource::new();
        latest.follow(BufReader::new(Reports(
            &latest,
            vec![
                ("com.apple.keylayout.ABC\n", None),
                ("com.tencent.inputmethod.wetype\n", Some(ABC)),
                // The watcher sends an empty line when macOS names no source.
                ("\n", Some(WECHAT)),
                ("com.apple.keylayout.ABC\n", None),
                ("", Some(ABC)),
            ],
        )));
        assert_eq!(confirm(&latest, ABC), None);
    }
}
