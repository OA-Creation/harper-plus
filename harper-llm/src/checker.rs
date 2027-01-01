//! Sentence selection, batching, caching and conversion to Harper lints.
use crate::LlmConfig;
use crate::check::{Outcome, apply_fixes, combine, interpret, prepare};
use crate::mask::ends_in_plain_prose;
use anyhow::{Result, ensure};
use harper_core::linting::{Lint, LintKind, Suggestion};
use harper_core::{Dialect, Document, Span, Token, TokenStringExt};
use lru::LruCache;
use std::collections::{BTreeSet, HashSet};
use std::num::NonZeroUsize;
use std::sync::Arc;
/// The origin tag (rule name) of LLM lints.
pub const LLM_ORIGIN_TAG: &str = "Llm";

/// Lower values are more important. Harper's own lints use 127 by default,
/// so Harper wins when an LLM lint overlaps with one of them.
const LLM_LINT_PRIORITY: u8 = 200;

/// The number of cached sentence outcomes.
const CACHE_CAPACITY: usize = 5000;

/// A sentence of a document and its location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sentence {
    pub span: Span<char>,
    pub text: String,
    /// Whether it ends with `.`, `!` or `?`.
    pub complete: bool,
}

/// The result of a cache lookup for a document.
#[derive(Debug, Default)]
pub struct Lookup {
    /// Lints for the sentences that are in the cache.
    pub lints: Vec<Lint>,
    /// Which service answered for the sentences that are in the cache. See
    /// [`LlmTransport::service`].
    pub services: Vec<(Span<char>, usize)>,
    /// The text of the sentences that are not in the cache yet.
    pub missing: Vec<String>,
    /// The last sentence of the document, if it is not in the cache and only
    /// [`LlmConfig::complete_sentences_only`] keeps it out of `missing`. Left out unless
    /// [`ends_in_plain_prose`], because half-written code or links cannot be masked.
    pub unfinished: Option<String>,
}

/// Some sentences have no answer, because the text of an answer ends too early.
#[derive(Debug)]
pub struct AnswerCutOff;

impl std::fmt::Display for AnswerCutOff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("The LLM answer stopped early.")
    }
}

impl std::error::Error for AnswerCutOff {}

/// Returns the assistant's text. The adapter owns service configuration,
/// cancellation and request limits.
pub trait LlmTransport: Send + Sync {
    fn complete(&self, system: &str, user: &str) -> impl Future<Output = Result<String>> + Send;

    /// A number for the service that answers now, which [`Lookup::services`] gives back.
    fn service(&self) -> usize {
        0
    }
}

/// One checker per transport and settings snapshot. Replace it when switching
/// providers or applications to discard the in-memory cache.
pub struct LlmChecker<T> {
    transport: T,
    config: LlmConfig,
    dialect: Dialect,
    /// The answer for each sentence and the service that gave it.
    cache: LruCache<String, (Outcome, usize)>,
}

impl<T: LlmTransport> LlmChecker<T> {
    pub fn new(transport: T, config: LlmConfig, dialect: Dialect) -> Self {
        Self {
            transport,
            config,
            dialect,
            cache: LruCache::new(NonZeroUsize::new(CACHE_CAPACITY).unwrap()),
        }
    }

    pub fn config(&self) -> &LlmConfig {
        &self.config
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// Forgets the answers that depend on a word that was added or removed.
    pub fn set_user_words(&mut self, words: &Arc<BTreeSet<String>>) {
        self.config.change_user_words(words, &mut self.cache);
    }

    /// Recompute document offsets even for repeated or moved sentences.
    pub fn lookup(&mut self, document: &Document) -> Lookup {
        let mut result = Lookup::default();
        let mut seen = HashSet::new();
        for sentence in all_sentences(document, &self.config) {
            if let Some((outcome, service)) = self.cache.get(&sentence.text) {
                result.services.push((sentence.span, *service));
                let mut lints = outcome_to_lints(&sentence, outcome);
                // The model is asked to keep these words, but it can still change one.
                lints.retain(|lint| {
                    let old = lint.span.get_content_string(document.get_source());
                    lint.suggestions.iter().all(|suggestion| match suggestion {
                        Suggestion::ReplaceWith(new) => {
                            let new: String = new.iter().collect();
                            self.config.keeps_user_words(&old, &new)
                        }
                        _ => self.config.keeps_user_words(&old, ""),
                    })
                });
                result.lints.extend(lints);
            } else if self.config.complete_sentences_only && !sentence.complete {
                let (before, rest) = document.get_source().split_at(sentence.span.end);
                let before: String = before.iter().collect();
                if rest.iter().all(|c| c.is_whitespace()) && ends_in_plain_prose(&before) {
                    result.unfinished = Some(sentence.text);
                }
            } else if seen.insert(sentence.text.clone()) {
                result.missing.push(sentence.text);
            }
        }
        result
    }

    /// Pass the missing texts from lookup. Dropping this future leaves
    /// unfinished batches eligible for a later request.
    /// It fails after the last batch when an answer stopped early. The sentences
    /// without an answer then stay missing.
    pub async fn check_missing(&mut self, missing: Vec<String>) -> Result<()> {
        self.check_missing_with(missing, |_, _| {}).await
    }

    /// Like [`Self::check_missing`]. Calls `before` with each batch when it is next, and with
    /// the answers so far.
    pub async fn check_missing_with(
        &mut self,
        missing: Vec<String>,
        mut before: impl FnMut(&mut Self, &[String]),
    ) -> Result<()> {
        let mut cut_off = false;
        for batch in batches(&self.config, missing) {
            before(self, &batch);
            let outcomes = self.check_batch(&batch).await?;
            for (text, outcome) in batch.into_iter().zip(outcomes) {
                if outcome == Outcome::Unanswered {
                    cut_off = true;
                } else {
                    self.cache.put(text, (outcome, self.transport.service()));
                }
            }
        }
        ensure!(!cut_off, AnswerCutOff);
        Ok(())
    }

    async fn request(&self, batch: Vec<String>, note: Option<&str>) -> Result<Vec<Outcome>> {
        let prepared = prepare(&self.config, self.dialect, batch, note);
        let body = self
            .transport
            .complete(&prepared.system, &prepared.user)
            .await?;
        interpret(&prepared, &self.config, &body)
    }

    /// The optional second pass rechecks accepted changes and retries echoes.
    /// Keep the first answer when the follow-up fails.
    async fn check_batch(&self, batch: &[String]) -> Result<Vec<Outcome>> {
        let mut outcomes = self.request(batch.to_vec(), None).await?;
        if !self.config.second_pass {
            return Ok(outcomes);
        }
        let first_fixes: Vec<_> = outcomes
            .iter()
            .enumerate()
            .filter_map(|(i, outcome)| match outcome {
                Outcome::Fixed(fixes) => Some((i, apply_fixes(&batch[i], fixes))),
                _ => None,
            })
            .collect();
        // Limit retries for unchanged sentences, even when the whole batch echoed.
        let echoes: Vec<_> = outcomes
            .iter()
            .enumerate()
            .filter(|(_, outcome)| **outcome == Outcome::Echo)
            .take(4)
            .map(|(i, _)| i)
            .collect();
        for i in echoes {
            if let Ok(mut retry) = self
                .request(vec![batch[i].clone()], Some(crate::prompt::ECHO_NOTE))
                .await
                && let Some(Outcome::Fixed(fixes)) = retry.pop()
            {
                outcomes[i] = Outcome::Fixed(fixes);
            }
        }
        let (indices, corrected): (Vec<_>, Vec<_>) = first_fixes.into_iter().unzip();
        if !corrected.is_empty()
            && let Ok(second) = self.request(corrected, None).await
        {
            for (i, outcome) in indices.into_iter().zip(second) {
                if let (Outcome::Fixed(first), Outcome::Fixed(more)) = (&outcomes[i], outcome)
                    && let Some(joined) =
                        combine(&batch[i], first, &more, self.config.max_edit_ratio)
                {
                    outcomes[i] = joined;
                }
            }
        }
        Ok(outcomes)
    }
}

/// Splits sentences into request batches of at most [`LlmConfig::batch_size`] sentences
/// and [`LlmConfig::max_batch_chars`] characters. A longer sentence gets its own batch.
pub fn batches(config: &LlmConfig, sentences: Vec<String>) -> Vec<Vec<String>> {
    let batch_size = config.batch_size.max(1);

    sentences
        .into_iter()
        .fold(Vec::new(), |mut batches, sentence| {
            let fits = batches.last().is_some_and(|batch: &Vec<String>| {
                let chars: usize = batch.iter().map(|s| s.chars().count()).sum();
                batch.len() < batch_size
                    && chars + sentence.chars().count() <= config.max_batch_chars
            });

            if fits {
                batches.last_mut().unwrap().push(sentence);
            } else {
                batches.push(vec![sentence]);
            }
            batches
        })
}

/// Gets the sentences of a document that are worth an LLM request.
///
/// A sentence is skipped when it has fewer than [`LlmConfig::min_words`] words or contains
/// a code block. When [`LlmConfig::complete_sentences_only`] is set, a sentence must also
/// end with `.`, `!` or `?`.
pub fn sentences(document: &Document, config: &LlmConfig) -> Vec<Sentence> {
    let mut sentences = all_sentences(document, config);
    sentences.retain(|sentence| sentence.complete || !config.complete_sentences_only);
    sentences
}

fn all_sentences(document: &Document, config: &LlmConfig) -> Vec<Sentence> {
    let source = document.get_source();

    // Markdown offsets are bytes. Document spans count Unicode characters.
    let full: String = source.iter().collect();
    let ranges = crate::mask::protected_ranges(&full);
    let mut boundaries = full.char_indices().map(|(i, _)| i).collect::<Vec<_>>();
    boundaries.push(full.len());

    // Where the marks after the sentence before end.
    let mut marks_end = 0;
    sentence_tokens(document)
        .filter_map(|tokens| {
            let mut content: Vec<&Token> = tokens
                .iter()
                .filter(|token| !token.kind.is_whitespace() && !token.kind.is_paragraph_break())
                .collect();

            // Harper ends a sentence at the first `.`, `!` or `?`, so the marks that follow would go
            // to the next sentence. Asked about a half pair, the model closes it a second time.
            content.retain(|token| token.span.start >= marks_end);
            let complete = content
                .last()
                .is_some_and(|token| token.kind.is_sentence_terminator());
            let end = content.last()?.span.end;
            // A name is still missing.
            let complete = complete
                && !(ends_with_word_of(TITLES, tokens, source)
                    && source[end..].iter().all(|c| c.is_whitespace()));
            if complete {
                marks_end = end + closing_marks(&source[end..]);
            }
            // Inline code is unlintable too, but `mask` protects it. Block-level unlintable
            // content (a code block) has line breaks, and the whole sentence is skipped.
            let has_block_unlintable = content.iter().any(|token| {
                token.kind.is_unlintable() && token.span.get_content(source).contains(&'\n')
            });
            let word_count = content.iter().filter(|token| token.kind.is_word()).count();

            if has_block_unlintable || word_count < config.min_words {
                return None;
            }

            let mut span = Span::new(content.first()?.span.start, end);
            while complete
                && span.end < marks_end
                && closes(&source[span.start..span.end], source[span.end])
            {
                span.end += 1;
            }

            // A sentence fragment cannot reconstruct a link or code delimiter outside it.
            let start = boundaries[span.start];
            let end = boundaries[span.end];
            let first = ranges.partition_point(|range| range.end <= start);
            let local = &full[start..end];
            if ranges.get(first).is_some_and(|range| range.start < end) {
                let local_ranges = crate::mask::protected_ranges(local);
                if ranges[first..]
                    .iter()
                    .take_while(|range| range.start < end)
                    .any(|range| {
                        range.start < start
                            || range.end > end
                            || !local_ranges.iter().any(|r| {
                                r.start + start <= range.start && r.end + start >= range.end
                            })
                    })
                {
                    return None;
                }
            }

            Some(Sentence {
                span,
                text: local.to_owned(),
                complete,
            })
        })
        .collect()
}

/// Abbreviations that come before a name, so their period does not end a sentence.
const TITLES: &[&str] = &["Mr", "Mrs", "Ms", "Dr", "Prof", "St", "mr", "mrs", "dr"];
/// Abbreviations that come before a number.
const BEFORE_NUMBER: &[&str] = &["No", "no", "Fig", "fig", "Vol", "vol", "Approx", "approx"];
/// Abbreviations that can also be the last word of a sentence.
const ABBREVIATIONS: &[&str] = &[
    "Inc", "Ltd", "Co", "Corp", "Jr", "Sr", "Dept", "inc", "ltd", "co", "corp", "jr", "sr", "dept",
];

/// The sentences of Harper, which ends one at each period, but whole when the period belongs to an
/// abbreviation.
fn sentence_tokens(document: &Document) -> impl Iterator<Item = &[Token]> {
    let tokens = document.get_tokens();
    let (mut start, mut end) = (0, 0);
    document.iter_sentences().filter_map(move |part| {
        end += part.len();
        if goes_on_after_abbreviation(part, &tokens[end..], document.get_source()) {
            return None;
        }
        let sentence = &tokens[start..end];
        start = end;
        Some(sentence)
    })
}

fn goes_on_after_abbreviation(part: &[Token], rest: &[Token], source: &[char]) -> bool {
    let Some(next) = rest.iter().find(|token| !token.kind.is_space()) else {
        return false;
    };
    let Some(first) = next.span.get_content(source).first() else {
        return false;
    };
    (next.kind.is_word() && ends_with_word_of(TITLES, part, source))
        || (first.is_ascii_digit() && ends_with_word_of(BEFORE_NUMBER, part, source))
        || ((first.is_lowercase() || ",;:".contains(*first))
            && ends_with_word_of(ABBREVIATIONS, part, source))
}

/// Whether `tokens` end with one of the `words` and a period.
fn ends_with_word_of(words: &[&str], tokens: &[Token], source: &[char]) -> bool {
    let [.., word, period] = tokens else {
        return false;
    };
    period.kind.is_period()
        && word.span.end == period.span.start
        && words.contains(&word.span.get_content_string(source).as_str())
}

/// How many marks at the start of `chars` belong to the sentence that ends before them, or to a pair
/// that it closes. None without a quotation mark or bracket, or when the sentence goes on after them,
/// as in `"Why?" he asked.`
fn closing_marks(chars: &[char]) -> usize {
    let marks = chars
        .iter()
        .take_while(|c| is_closing_mark(**c) || is_final_mark(**c))
        .count();
    let rest = &chars[marks..];
    let spaces = rest.iter().take_while(|c| c.is_whitespace()).count();
    let line_breaks = rest[..spaces].iter().filter(|c| **c == '\n').count();
    let goes_on = rest.get(spaces).is_some_and(|c| match line_breaks {
        0 => c.is_lowercase() || ",;:-–—…/".contains(*c) || (spaces == 0 && c.is_alphanumeric()),
        1 => c.is_lowercase(),
        _ => false,
    });
    if goes_on || !chars[..marks].iter().any(|c| is_closing_mark(*c)) {
        0
    } else {
        marks
    }
}

fn is_final_mark(c: char) -> bool {
    matches!(c, '.' | '!' | '?')
}

/// Whether `mark`, right after `sentence`, is a final mark too or closes a pair that `sentence`
/// opens.
fn closes(sentence: &[char], mark: char) -> bool {
    let count = |mark: char| sentence.iter().filter(|c| **c == mark).count();
    match mark {
        ')' => count('(') > count(')'),
        ']' => count('[') > count(']'),
        '”' => count('“') > count('”'),
        '"' => count('"') % 2 == 1,
        '\'' | '’' => {
            // After a letter, it can be an apostrophe, as in "the dogs' food".
            let (mut opened, mut closed) = (0, 0);
            for (i, c) in sentence.iter().enumerate() {
                let before = i.checked_sub(1).map(|i| sentence[i]);
                let opens = before.is_none_or(|c| c.is_whitespace() || "([\"“".contains(c));
                if *c == '‘' || (*c == mark && mark == '\'' && opens) {
                    opened += 1;
                } else if *c == mark && before.is_some_and(|c| !c.is_alphanumeric()) {
                    closed += 1;
                }
            }
            opened > closed
        }
        _ => is_final_mark(mark),
    }
}

pub(crate) fn is_closing_mark(c: char) -> bool {
    matches!(c, '"' | '\'' | '”' | '’' | ')' | ']')
}

/// Converts the outcome for one sentence to lints with document positions.
pub fn outcome_to_lints(sentence: &Sentence, outcome: &Outcome) -> Vec<Lint> {
    let Outcome::Fixed(fixes) = outcome else {
        return Vec::new();
    };

    fixes
        .iter()
        .map(|fix| Lint {
            span: Span::new(
                sentence.span.start + fix.start,
                sentence.span.start + fix.end,
            ),
            lint_kind: lint_kind(&fix.kind),
            suggestions: vec![if fix.replacement.is_empty() {
                Suggestion::Remove
            } else {
                Suggestion::ReplaceWith(fix.replacement.chars().collect())
            }],
            message: fix.why.clone(),
            priority: LLM_LINT_PRIORITY,
        })
        .collect()
}

fn lint_kind(kind: &str) -> LintKind {
    match kind {
        "word" => LintKind::WordChoice,
        "punctuation" => LintKind::Punctuation,
        "clarity" => LintKind::Readability,
        "redundancy" => LintKind::Redundancy,
        _ => LintKind::Grammar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(found: &[Sentence]) -> Vec<&str> {
        found.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn complete_sentences_only_skips_the_last_unfinished_sentence() {
        let document = Document::new_plain_english_curated(
            "Yesterday I go to the store. Hi. I am still typing this",
        );

        let config = LlmConfig::default();
        assert_eq!(
            texts(&sentences(&document, &config)),
            vec!["Yesterday I go to the store."]
        );

        let chat = LlmConfig {
            complete_sentences_only: false,
            ..LlmConfig::default()
        };
        assert_eq!(
            texts(&sentences(&document, &chat)),
            vec!["Yesterday I go to the store.", "I am still typing this"]
        );
    }

    #[test]
    fn an_abbreviation_does_not_end_a_sentence() {
        for text in [
            "Please wait for Mr. Smith at the door.",
            "Please wait for mr. smith at the door.",
            "We asked Dr. Lee and Prof. Kim about it.",
            "They works at Example Inc. and like it.",
            "They works at Example Inc., a big company.",
            "He is the boss of Example Ltd. now.",
            "You can see it in Fig. 3 on the left.",
            "We met **Mr.** Smith at the door.",
            "He met Mr. Smith at Example Inc.",
            "He said (to Mr. Smith) that they left.",
        ] {
            let text = format!("{text} Then we go home.");
            let document = Document::new_markdown_default_curated(&text);
            let found = sentences(&document, &LlmConfig::default());
            let first = text.strip_suffix(" Then we go home.").unwrap();
            assert_eq!(texts(&found), [first, "Then we go home."]);
        }
        for text in [
            "We both work at Example Inc.\n\nthen we go home.",
            "We both work at Example Inc.\nthen we go home.",
            "He is my dear Mr.\n\nThen we go home.",
            "We like the old plan. then we go home.",
            "He said that they have no. Then we go home.",
        ] {
            let document = Document::new_markdown_default_curated(text);
            let found = sentences(&document, &LlmConfig::default());
            assert_eq!(found.len(), 2, "{text}");
        }
    }

    #[test]
    fn a_sentence_that_ends_with_a_title_is_unfinished() {
        let text = "Then we go home. Please wait for Mr.";
        let document = Document::new_markdown_default_curated(text);
        let fake = Fake(Mutex::default());
        let found =
            LlmChecker::new(fake, LlmConfig::default(), Dialect::American).lookup(&document);
        assert_eq!(found.missing, ["Then we go home."]);
        assert_eq!(found.unfinished.as_deref(), Some("Please wait for Mr."));
    }

    #[test]
    fn a_closing_mark_stays_with_its_sentence() {
        let second = "Then we go home.";
        for first in [
            "We will come tomorrow (if the weather is good.)",
            "We will come tomorrow [if the weather is good.]",
            "My boss said, \"You must finish it today.\"",
            "My boss said, “You don’t need it today!”",
            "My boss said, 'You don't need it today?'",
            "My boss said, ‘You don’t need it today.’",
            "We asked him (he said \"I am busy.\")",
            "My boss said, 'You saw the dogs' food.'",
            "My boss said, ‘You saw the dogs’ food.’",
            "We will come tomorrow (is that right?).",
            "Did he say \"I am busy.\"?",
            "We will come tomorrow (are you sure?!)",
            "My boss said, \"You must finish it today!!\"",
            "We will come tomorrow.",
        ] {
            for gap in [" ", "\n", "\n\n"] {
                let text = format!("{first}{gap}{second}");
                let document = Document::new_markdown_default_curated(&text);
                let found = sentences(&document, &LlmConfig::default());
                assert_eq!(texts(&found), [first, second], "{text}");
                let chars: Vec<char> = text.chars().collect();
                for sentence in found {
                    let at: String = chars[sentence.span.start..sentence.span.end]
                        .iter()
                        .collect();
                    assert_eq!(at, sentence.text);
                }
            }
            let document = Document::new_markdown_default_curated(first);
            assert_eq!(texts(&sentences(&document, &LlmConfig::default())), [first]);
        }
    }

    #[test]
    fn a_mark_that_closes_an_earlier_sentence_is_in_no_sentence() {
        for (text, expected) in [
            (
                "(We will come tomorrow. Then we go home.) After that we sleep.",
                [
                    "(We will come tomorrow.",
                    "Then we go home.",
                    "After that we sleep.",
                ],
            ),
            (
                "“We will come tomorrow. Then we go home.” \"Why is that?\" I asked him.",
                [
                    "“We will come tomorrow.",
                    "Then we go home.",
                    "\"Why is that?\"",
                ],
            ),
            (
                "'We met Ann today. We saw the dogs' food.' After that we sleep.",
                [
                    "'We met Ann today.",
                    "We saw the dogs' food.",
                    "After that we sleep.",
                ],
            ),
        ] {
            let document = Document::new_markdown_default_curated(text);
            let found = sentences(&document, &LlmConfig::default());
            assert_eq!(texts(&found)[..3], expected);
        }
    }

    #[test]
    fn a_sentence_that_goes_on_after_the_closing_mark_keeps_its_parts() {
        for (text, expected) in [
            (
                "\"You must finish it today!\" he said to me.",
                ["\"You must finish it today!", "\" he said to me."],
            ),
            (
                "We met them (do you remember?), and then we went home.",
                ["We met them (do you remember?", "), and then we went home."],
            ),
            (
                "\"Why is that now?\" - he asked me again.",
                ["\"Why is that now?", "\" - he asked me again."],
            ),
        ] {
            let document = Document::new_markdown_default_curated(text);
            assert_eq!(
                texts(&sentences(&document, &LlmConfig::default())),
                expected
            );
        }
    }

    #[test]
    fn a_new_paragraph_can_start_with_a_small_letter() {
        let text = "We will come (if the weather is good.)\n\nim the new cook.";
        let document = Document::new_markdown_default_curated(text);
        assert_eq!(
            texts(&sentences(&document, &LlmConfig::default())),
            ["We will come (if the weather is good.)", "im the new cook."]
        );
    }

    #[test]
    fn only_the_last_sentence_counts_as_unfinished() {
        let fake = Fake(Mutex::default());
        let mut checker = LlmChecker::new(fake, LlmConfig::default(), Dialect::American);
        for (text, missing, unfinished) in [
            (
                "We has a plan\n\nHe go home. im the new cook\n",
                vec!["He go home."],
                Some("im the new cook"),
            ),
            ("im the new cook.", vec!["im the new cook."], None),
            ("im the new cook\n\nHe go home.", vec!["He go home."], None),
            ("im the new cook\n\nok", vec![], None),
            ("im the new cook\n\n```\nlet x = 1;\n```", vec![], None),
        ] {
            let result = checker.lookup(&Document::new_markdown_default_curated(text));
            assert_eq!(result.missing, missing, "{text}");
            assert_eq!(result.unfinished.as_deref(), unfinished, "{text}");
        }
    }

    #[test]
    fn half_written_code_and_links_are_never_unfinished_sentences() {
        let fake = Fake(Mutex::default());
        let mut checker = LlmChecker::new(fake, LlmConfig::default(), Dialect::American);
        let mut unfinished = |text: &str| {
            checker
                .lookup(&Document::new_markdown_default_curated(text))
                .unfinished
                .is_some()
        };
        for text in [
            "Please run `export DEMO=abc123",
            "Set $HOME then run `$NAME DEMO",
            "Set $HOME then run ``$NAME DEMO",
            "- Open the terminal\n\n    Please run `export DEMO=abc123",
            "- Open the page\n\n    Please read the [DEMO page",
            "```\na\n\nb\n```\nThen please run `export DEMO=abc123",
            "```\na\n\nb\n```\nThen please run ``export DEMO=abc123",
            "Please run `export DEMO` now",
            "Please run `first. Then run second DEMO",
            "Please read the [DEMO page",
            "Please read the [DEMO page](https://example.org",
            "Please read the [[DEMO page",
            "The result is $x + DEMO",
            "The result is $2x + DEMO",
            "Please check this ```js\nlet a\n\nreturn the DEMO",
            "Please set demo = \"DEMO\"",
            "Please connect to 192.0.2",
            "Please use the <span DEMO",
            "Please connect to demo:DEMO",
            "Please connect to demo1:4DEMO",
            "Please connect to demo1:8080",
            "Please connect to demo:%DEMO",
            "Please connect to demo:-DEMO",
            "Please connect to (demo:'DEMO",
            "Please set the DEMO=abc123",
            "Please write to demo@exam",
        ] {
            assert!(!unfinished(text), "{text}");
        }
        for text in [
            "Read https://example.org/DEMO first.\n\nThen it's 3.5% off at 10:30 (a well-known shop)",
            "Here is the plan:",
            "我 think this are good 😀",
        ] {
            assert!(unfinished(text), "{text}");
        }
    }

    #[test]
    fn inline_code_is_kept_and_code_blocks_are_skipped() {
        let document = Document::new_markdown_default_curated(
            "Run `pnpm test` before you open a pull request.\n\n```\nlet x = 1;\nfoo();\nbar();\n```\n",
        );

        assert_eq!(
            texts(&sentences(&document, &LlmConfig::default())),
            vec!["Run `pnpm test` before you open a pull request."]
        );
    }

    #[test]
    fn sentence_spans_point_into_the_source() {
        let source = "Café 😀 is nice.  Yesterday I go to the store.";
        let document = Document::new_plain_english_curated(source);
        let chars: Vec<char> = source.chars().collect();

        for sentence in sentences(&document, &LlmConfig::default()) {
            assert_eq!(sentence.span.get_content_string(&chars), sentence.text);
        }
    }

    #[test]
    fn batches_respect_size_and_char_limits() {
        let config = LlmConfig {
            batch_size: 2,
            max_batch_chars: 10,
            ..LlmConfig::default()
        };
        let input = ["aaa", "bbb", "ccc", "dddddddddddd", "e"]
            .map(str::to_owned)
            .to_vec();

        assert_eq!(
            batches(&config, input),
            vec![
                vec!["aaa", "bbb"],
                vec!["ccc"],
                vec!["dddddddddddd"],
                vec!["e"]
            ]
        );
    }

    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct Fake(Mutex<VecDeque<String>>);
    impl LlmTransport for Fake {
        async fn complete(&self, system: &str, user: &str) -> Result<String> {
            assert!(system.contains("each separate change"));
            assert!(user.contains("<s id=\"1\">"));
            Ok(self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected request"))
        }
    }

    #[tokio::test]
    async fn request_omits_links_and_code() {
        struct Inspect;
        impl LlmTransport for Inspect {
            async fn complete(&self, _: &str, user: &str) -> Result<String> {
                assert!(user.contains("Visible"));
                for protected in [
                    "DEMO",
                    "example.org",
                    "ticket=",
                    "PRIVATE",
                    "HIDDEN",
                    "SECRET",
                ] {
                    assert!(!user.contains(protected), "{user}");
                }
                Ok(r#"{"fixes":[]}"#.into())
            }
        }
        let checker = LlmChecker::new(Inspect, LlmConfig::default(), Dialect::American);
        checker
            .request(
                vec![
                    "Visible https://example.org/a(b)?ticket=DEMO here.".into(),
                    "Read [PRIVATE](https://example.org/a(b)?ticket=DEMO) now.".into(),
                    "See <code class='a'>HIDDEN</code> here.".into(),
                    "Run ````one ` SECRET `` end```` now.".into(),
                ],
                None,
            )
            .await
            .unwrap();
    }

    #[test]
    fn skips_fragments_split_inside_code() {
        let doc = Document::new_plain_english_curated(
            "Café see <code>one two three four. SECRET is a private sentence. End</code> here.",
        );
        assert!(
            sentences(&doc, &LlmConfig::default())
                .iter()
                .all(|s| !s.text.contains("SECRET"))
        );
    }

    #[test]
    fn document_sentences_never_expose_split_protected_text() {
        for (text, visible) in [
            (
                "Yesterday we go to www.example.org/DEMO?a=DEMO. It were nice.",
                1,
            ),
            ("Yesterday we go to example.org for lunch. It were nice.", 2),
            (
                "It were nice. <pre>We has DEMO here. We has DEMO there.\n\nDEMO is one sentence.</pre>",
                1,
            ),
            (
                "It were nice. <pre>We has DEMO here.\n\nDEMO is one sentence.",
                1,
            ),
        ] {
            let doc = Document::new_markdown_default_curated(text);
            let found = sentences(&doc, &LlmConfig::default());
            assert_eq!(found.len(), visible, "{found:?}");
            let prepared = prepare(
                &LlmConfig::default(),
                Dialect::American,
                found.into_iter().map(|s| s.text).collect(),
                None,
            );
            assert!(!prepared.user.contains("DEMO"), "{}", prepared.user);
        }
    }

    const PAST: &str = r#"{"fixes":[{"id":1,"text":"Yesterday we went to the office.","changes":[{"old":"go","new":"went","why":"Yesterday requires past tense."}]}]}"#;

    #[tokio::test]
    async fn retries_parse_errors_and_reuses_one_result_at_multiple_offsets() {
        let fake = Fake(Mutex::new(["", PAST].map(str::to_owned).into()));
        let mut checker = LlmChecker::new(fake, LlmConfig::default(), Dialect::American);
        let doc = Document::new_plain_english_curated(
            "Yesterday we go to the office. Yesterday we go to the office.",
        );
        let missing = checker.lookup(&doc).missing;
        assert_eq!(missing.len(), 1);
        assert!(checker.check_missing(missing).await.is_err());
        let missing = checker.lookup(&doc).missing;
        checker.check_missing(missing).await.unwrap();
        let result = checker.lookup(&doc);
        assert!(result.missing.is_empty());
        assert_eq!(result.lints.len(), 2);
        for lint in result.lints {
            assert_eq!(lint.span.get_content_string(doc.get_source()), "go");
            assert_eq!(
                lint.suggestions,
                [Suggestion::ReplaceWith("went".chars().collect())]
            );
            assert_eq!(lint.message, "Yesterday requires past tense.");
        }
    }

    #[tokio::test]
    async fn only_answers_with_a_changed_user_word_are_forgotten() {
        let words = |words: &[&str]| Arc::new(words.iter().map(|w| w.to_string()).collect());
        let answer = r#"{"fixes":[{"id":1,"text":"Yesterday we set the flag.","changes":[{"old":"flg","new":"flag","why":"Misspelled."}]},{"id":2,"text":"Yesterday we went to the office.","changes":[{"old":"go","new":"went","why":"Yesterday requires past tense."}]}]}"#;
        let fake = Fake(Mutex::new([answer.to_owned()].into()));
        let mut checker = LlmChecker::new(fake, LlmConfig::default(), Dialect::American);
        let first = "Yesterday we set the Flg.";
        let doc = Document::new_plain_english_curated(
            "Yesterday we set the Flg. Yesterday we go to the office. See `jira` for more now.",
        );
        let missing = checker.lookup(&doc).missing;
        checker.check_missing(missing).await.unwrap();
        assert_eq!(checker.lookup(&doc).lints.len(), 2);

        checker.set_user_words(&words(&["jira"]));
        assert!(checker.lookup(&doc).missing.is_empty());
        checker.set_user_words(&words(&["jira", "flg"]));
        let found = checker.lookup(&doc);
        assert_eq!(found.missing, [first]);
        assert_eq!(found.lints.len(), 1);

        // The model changes the word although it should not.
        checker
            .transport
            .0
            .lock()
            .unwrap()
            .push_back(answer.to_owned());
        checker.check_missing(found.missing).await.unwrap();
        let found = checker.lookup(&doc);
        assert!(found.missing.is_empty());
        assert_eq!(found.lints.len(), 1);

        checker.set_user_words(&words(&["jira"]));
        assert_eq!(checker.lookup(&doc).missing, [first]);
    }

    #[tokio::test]
    async fn sentences_after_a_cut_off_answer_stay_missing() {
        let cut = format!(
            r#"{},{{"id":2,"text":"Today they"#,
            PAST.strip_suffix("]}").unwrap()
        );
        let doc = Document::new_plain_english_curated(
            "Yesterday we go to the office. Today they goes to the office. We like the office.",
        );
        let first = "Yesterday we go to the office.";
        let second = "Today they goes to the office.";
        for (answer, lints, still_missing) in [
            (cut.as_str(), 1, vec![second]),
            (&cut[..30], 0, vec![first, second]),
        ] {
            let answers = [answer.to_owned(), r#"{"fixes":[]}"#.to_owned()];
            let fake = Fake(Mutex::new(answers.into()));
            let config = LlmConfig {
                batch_size: 2,
                ..Default::default()
            };
            let mut checker = LlmChecker::new(fake, config, Dialect::American);
            let missing = checker.lookup(&doc).missing;
            assert_eq!(missing.len(), 3);
            assert!(checker.check_missing(missing).await.is_err());
            let result = checker.lookup(&doc);
            assert_eq!(result.lints.len(), lints);
            assert_eq!(result.missing, still_missing);
        }
    }

    #[tokio::test]
    async fn optional_retry_resolves_an_echo() {
        let fake = Fake(Mutex::new(
            [
                r#"{"fixes":[{"id":1,"text":"Yesterday we go to the office."}]}"#,
                PAST,
            ]
            .map(str::to_owned)
            .into(),
        ));
        let checker = LlmChecker::new(
            fake,
            LlmConfig {
                second_pass: true,
                ..Default::default()
            },
            Dialect::American,
        );
        let result = checker
            .check_batch(&["Yesterday we go to the office.".into()])
            .await
            .unwrap();
        assert!(matches!(&result[0], Outcome::Fixed(fixes) if fixes[0].replacement == "went"));
    }

    #[tokio::test]
    async fn combines_second_pass_reasons() {
        let fake = Fake(Mutex::new([
            r#"{"fixes":[{"id":1,"text":"We were ready and she go home.","why":"Plural subject."}]}"#,
            r#"{"fixes":[{"id":1,"text":"We were ready and she went home.","why":"Past tense."}]}"#
        ].map(str::to_owned).into()));
        let checker = LlmChecker::new(
            fake,
            LlmConfig {
                second_pass: true,
                ..Default::default()
            },
            Dialect::American,
        );
        let result = checker
            .check_batch(&["We was ready and she go home.".into()])
            .await
            .unwrap();
        let Outcome::Fixed(fixes) = &result[0] else {
            panic!()
        };
        assert_eq!(
            fixes.iter().map(|fix| fix.why.as_str()).collect::<Vec<_>>(),
            ["Plural subject.", "Past tense."]
        );
    }
}
