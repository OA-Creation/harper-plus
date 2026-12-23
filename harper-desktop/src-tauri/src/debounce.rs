use harper_core::linting::Lint;
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct DebounceState {
    resume_immediately: bool,
    last_observed_text: Option<String>,
    last_text_change: Option<Instant>,
    last_linted_text: Option<String>,
    last_lints: BTreeMap<String, Vec<Lint>>,
}

impl DebounceState {
    pub fn pause(&mut self) {
        *self = Self {
            resume_immediately: true,
            ..Self::default()
        };
    }

    pub fn status(&mut self, text: &str, debounce_ms: u64) -> DebounceStatus {
        if std::mem::take(&mut self.resume_immediately) {
            self.last_observed_text = Some(text.to_owned());
            return DebounceStatus::Ready;
        }
        if self.last_linted_text.as_deref() == Some(text) {
            return DebounceStatus::Cached(self.last_lints.clone());
        }
        if debounce_ms == 0 {
            return DebounceStatus::Ready;
        }

        let now = Instant::now();

        if self.last_observed_text.as_deref() != Some(text) {
            self.last_observed_text = Some(text.to_string());
            self.last_text_change = Some(now);
            self.last_linted_text = None;
            self.last_lints.clear();

            return DebounceStatus::Cached(BTreeMap::new());
        }

        let Some(last_text_change) = self.last_text_change else {
            self.last_text_change = Some(now);
            return DebounceStatus::Cached(BTreeMap::new());
        };

        if now.duration_since(last_text_change) < Duration::from_millis(debounce_ms) {
            return DebounceStatus::Cached(BTreeMap::new());
        }

        DebounceStatus::Ready
    }

    pub fn store_lints(&mut self, text: &str, lints: &BTreeMap<String, Vec<Lint>>) {
        self.last_linted_text = Some(text.to_string());
        self.last_lints = lints.clone();
    }
}

pub enum DebounceStatus {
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
        state.store_lints("before", &old);
        state.pause();
        assert!(state.last_lints.is_empty());
        assert!(matches!(state.status("before", 500), DebounceStatus::Ready));
        state.store_lints("before", &BTreeMap::new());
        assert!(matches!(
            state.status("before", 500),
            DebounceStatus::Cached(_)
        ));
        assert!(matches!(
            state.status("after", 500),
            DebounceStatus::Cached(_)
        ));
    }

    #[test]
    fn without_a_delay_only_new_text_is_checked_at_once() {
        let mut state = DebounceState::default();
        let lints = BTreeMap::from([("Spelling".to_owned(), vec![Lint::default()])]);
        for text in ["I recieve it.", "Now I recieve it.", "I recieve it."] {
            assert!(matches!(state.status(text, 0), DebounceStatus::Ready));
            state.store_lints(text, &lints);
            for _ in 0..2 {
                assert!(
                    matches!(state.status(text, 0), DebounceStatus::Cached(cached) if cached == lints)
                );
            }
        }
        state.pause();
        assert!(matches!(
            state.status("I recieve it.", 0),
            DebounceStatus::Ready
        ));
    }

    #[test]
    fn changed_text_never_offers_old_actions_during_delay() {
        for edited in ["I believe it.", "Now I recieve it."] {
            let mut state = DebounceState::default();
            state.pause();
            let old = "I recieve it.";
            let actions = BTreeMap::from([("Spelling".to_owned(), vec![Lint::default()])]);
            assert!(matches!(state.status(old, 300), DebounceStatus::Ready));
            state.store_lints(old, &actions);
            assert!(
                matches!(state.status(old,300), DebounceStatus::Cached(lints) if !lints.is_empty())
            );
            for text in [edited, edited, old] {
                assert!(
                    matches!(state.status(text,300), DebounceStatus::Cached(lints) if lints.is_empty())
                );
            }
        }
    }

    #[test]
    fn identical_text_after_configuration_or_field_change_is_rechecked() {
        let mut state = DebounceState::default();
        let text = "same";
        state.status(text, 300);
        state.store_lints(text, &BTreeMap::from([("old".to_owned(), vec![])]));
        state.pause();
        assert!(matches!(state.status(text, 300), DebounceStatus::Ready));
    }
}
