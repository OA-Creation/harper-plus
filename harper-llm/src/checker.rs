//! Sentence selection, batching, caching and conversion to Harper lints.
use crate::LlmConfig;
use crate::check::{Outcome, apply_fixes, combine, interpret, prepare};
use crate::mask::ends_in_plain_prose;
use anyhow::{Result, ensure};
use harper_core::linting::{Lint, LintKind, Suggestion};
use harper_core::{Dialect, Document, Span, Token, TokenStringExt};
use lru::LruCache;
use std::collections::HashSet;
use std::num::NonZeroUsize;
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
/// providers, dictionaries or applications to discard the in-memory cache.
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

    /// Recompute document offsets even for repeated or moved sentences.
    pub fn lookup(&mut self, document: &Document) -> Lookup {
        let mut result = Lookup::default();
        let mut seen = HashSet::new();
        for sentence in all_sentences(document, &self.config) {
            if let Some((outcome, service)) = self.cache.get(&sentence.text) {
                result.services.push((sentence.span, *service));
                result.lints.extend(outcome_to_lints(&sentence, outcome));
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

    document
        .iter_sentences()
        .filter_map(|tokens| {
            let content: Vec<&Token> = tokens
                .iter()
                .filter(|token| !token.kind.is_whitespace() && !token.kind.is_paragraph_break())
                .collect();

            let complete = content
                .last()
                .is_some_and(|token| token.kind.is_sentence_terminator());
            // Inline code is unlintable too, but `mask` protects it. Block-level unlintable
            // content (a code block) has line breaks, and the whole sentence is skipped.
            let has_block_unlintable = content.iter().any(|token| {
                token.kind.is_unlintable() && token.span.get_content(source).contains(&'\n')
            });
            let word_count = content.iter().filter(|token| token.kind.is_word()).count();

            if has_block_unlintable || word_count < config.min_words {
                return None;
            }

            let span = Span::new(content.first()?.span.start, content.last()?.span.end);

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
