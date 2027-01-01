use std::collections::BTreeSet;
use std::sync::Arc;

use lru::LruCache;

use crate::mask::mask;

/// User settings for the LLM check.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmConfig {
    /// Sentences with fewer words than this are not sent to the LLM.
    pub min_words: usize,
    /// The maximum number of sentences in one request. Margin's evaluation found 8 to be
    /// the best value: 15 lowered recall, 4 was slower and not better.
    pub batch_size: usize,
    /// The maximum number of characters of sentence text in one request.
    pub max_batch_chars: usize,
    /// When `true`, only sentences that end with `.`, `!` or `?` are checked.
    /// This skips the sentence that is being typed in an editor.
    /// [`crate::Lookup::unfinished`] then names the last one, for a check once typing stops.
    pub complete_sentences_only: bool,
    /// A fix is rejected when it changes more than this share of the sentence's words
    /// (and more than one word).
    pub max_edit_ratio: f64,
    /// Disabled by default. Retries up to four echoed sentences and
    /// sends each sentence that the model fixed once more, as corrected, and adds the fixes
    /// of this second check. The model often finds only some errors of a sentence in one
    /// answer (for example a word order error, but not the misspelled word next to it).
    pub second_pass: bool,
    /// The words of the user dictionary, in lowercase. The request names the ones that its
    /// sentences contain, so that the model keeps them unchanged (see
    /// [`crate::prompt::KEEP_WORDS_NOTE`]). Not part of the settings: the integration sets it.
    pub user_words: Arc<BTreeSet<String>>,
}

impl LlmConfig {
    /// The words of `sentence` that are in [`Self::user_words`], as written in the sentence,
    /// each once, in order.
    pub fn user_words_in(&self, sentence: &str) -> Vec<String> {
        if self.user_words.is_empty() {
            return Vec::new();
        }
        crate::diff::tokenize(sentence)
            .into_iter()
            .filter(|token| token.chars().any(char::is_alphanumeric))
            .filter(|token| self.user_words.contains(&token.to_lowercase()))
            .fold(Vec::new(), |mut words, token| {
                if !words.contains(&token) {
                    words.push(token);
                }
                words
            })
    }

    /// Whether a change from `old` to `new` keeps each of the [`Self::user_words`]. It may add an
    /// ending, as in "Jiras" or "Jira's".
    pub fn keeps_user_words(&self, old: &str, new: &str) -> bool {
        let new = crate::diff::tokenize(&new.to_lowercase());
        self.user_words_in(old).iter().all(|word| {
            let word = word.to_lowercase();
            new.iter().any(|token| {
                token
                    .strip_prefix(&word)
                    .is_some_and(|ending| ["", "s", "es", "'s", "’s"].contains(&ending))
            })
        })
    }

    /// Replaces [`Self::user_words`]. Removes the answers from `cache` whose sentence has a word that
    /// was added or removed, because the request for it would be another one now.
    pub fn change_user_words<V>(
        &mut self,
        words: &Arc<BTreeSet<String>>,
        cache: &mut LruCache<String, V>,
    ) {
        if self.user_words == *words {
            return;
        }
        let changed = Self {
            user_words: Arc::new(&*self.user_words ^ &**words),
            ..self.clone()
        };
        self.user_words = words.clone();
        let outdated: Vec<String> = cache
            .iter()
            .map(|(sentence, _)| sentence)
            .filter(|sentence| !changed.user_words_in(&mask(sentence).text).is_empty())
            .cloned()
            .collect();
        for sentence in outdated {
            cache.pop(&sentence);
        }
    }
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            min_words: 3,
            batch_size: 8,
            max_batch_chars: 2400,
            complete_sentences_only: true,
            max_edit_ratio: 0.5,
            second_pass: false,
            user_words: Arc::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::LlmConfig;

    #[test]
    fn a_user_word_can_only_get_an_ending() {
        let config = LlmConfig {
            user_words: std::sync::Arc::new(["jef".to_owned()].into()),
            ..LlmConfig::default()
        };
        for (old, new, keeps) in [
            ("Jef", "Jeff", false),
            ("Jef", "", false),
            ("Jef go", "Jeff goes", false),
            ("Jef go", "Jef goes", true),
            ("Jef", "Jef's", true),
            ("jef", "Jef,", true),
            ("go", "goes", true),
        ] {
            assert_eq!(config.keeps_user_words(old, new), keeps, "{old} {new}");
        }
    }

    #[test]
    fn user_words_are_found_in_a_sentence_as_written() {
        let config = LlmConfig {
            user_words: std::sync::Arc::new(["flg".to_owned(), "notr".to_owned()].into()),
            ..LlmConfig::default()
        };

        assert_eq!(
            config.user_words_in("Add the flg to Notr, and the flg to the flag."),
            ["flg", "Notr"]
        );
        assert!(config.user_words_in("Nothing here.").is_empty());
        assert!(
            LlmConfig::default()
                .user_words_in("Add the flg.")
                .is_empty()
        );
    }
}
