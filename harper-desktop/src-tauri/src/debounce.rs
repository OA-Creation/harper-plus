use harper_core::linting::Lint;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(crate) struct DebounceState {
    resume_immediately: bool,
    last_observed_text: Option<String>,
    last_text_change: Option<Instant>,
    last_linted_text: Option<String>,
    last_lints: BTreeMap<String, Vec<Lint>>,
}

impl DebounceState {
    #[cfg(any(target_os = "macos", test))]
    pub fn pause(&mut self) {
        *self = Self {
            resume_immediately: true,
            ..Self::default()
        };
    }

    pub(crate) fn status(&mut self, text: &str, debounce_ms: u64) -> DebounceStatus {
        if std::mem::take(&mut self.resume_immediately) {
            self.last_observed_text = Some(text.to_owned());
            return DebounceStatus::Ready;
        }
        if debounce_ms == 0 {
            return DebounceStatus::Ready;
        }

        let now = Instant::now();

        if self.last_observed_text.as_deref() != Some(text) {
            self.last_observed_text = Some(text.to_string());
            self.last_text_change = Some(now);
            self.last_linted_text = None;

            return DebounceStatus::Cached(self.last_lints.clone());
        }

        if self.last_linted_text.as_deref() == Some(text) {
            return DebounceStatus::Cached(self.last_lints.clone());
        }

        let Some(last_text_change) = self.last_text_change else {
            self.last_text_change = Some(now);
            return DebounceStatus::Cached(self.last_lints.clone());
        };

        if now.duration_since(last_text_change) < Duration::from_millis(debounce_ms) {
            return DebounceStatus::Cached(self.last_lints.clone());
        }

        DebounceStatus::Ready
    }

    pub(crate) fn store_lints(
        &mut self,
        text: &str,
        debounce_ms: u64,
        lints: &BTreeMap<String, Vec<Lint>>,
    ) {
        if debounce_ms == 0 {
            return;
        }

        self.last_linted_text = Some(text.to_string());
        self.last_lints = lints.clone();
    }
}

pub(crate) enum DebounceStatus {
    Ready,
    Cached(BTreeMap<String, Vec<Lint>>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_source_resume_bypasses_delay_once_and_discards_cached_lints() {
        let mut state = DebounceState::default();
        let old = BTreeMap::from([("stale".to_string(), vec![])]);
        state.store_lints("before", 500, &old);
        state.pause();
        assert!(state.last_lints.is_empty());
        assert!(matches!(state.status("before", 500), DebounceStatus::Ready));
        state.store_lints("before", 500, &BTreeMap::new());
        assert!(matches!(
            state.status("before", 500),
            DebounceStatus::Cached(_)
        ));
        assert!(matches!(
            state.status("after", 500),
            DebounceStatus::Cached(_)
        ));
    }
}
