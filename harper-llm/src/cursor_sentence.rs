//! Finds the one sentence that a rewrite would replace.

use std::ops::Range;
use std::sync::LazyLock;

use harper_core::Span;
use regex::Regex;

use crate::fix_all::is_line_break;
use crate::guards::count_words;
use crate::mask::ends_in_plain_prose;
use crate::rewrite::can_rewrite;
use crate::{LlmConfig, Sentence};

/// A line like "Dear Ann,". Only a period or an empty line ends a sentence, so such a line counts as
/// the start of the next sentence. Without the comma or colon, it could be a sentence that runs over
/// lines. With letters only, it cannot start code, a tag or a link.
static GREETING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^\s*(?:hi|hello|hey|dear|good (?:morning|afternoon|evening))(?: +\p{L}[\p{L}.'’-]*){0,3} *[,:，：]\s*$",
    )
    .unwrap()
});

/// The sentence at the cursor, without a greeting on the lines before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorSentence {
    pub span: Span<char>,
    pub text: String,
    /// The whole sentence as the check knows it.
    pub checked: Sentence,
}

/// The sentence of `text` that contains the cursor, or that ends just before it on the same line.
///
/// `None` when it cannot be rewritten: a rewrite would lose a line break or a tab, it is too short,
/// or it is unfinished and [`ends_in_plain_prose`] does not allow the check to send it either.
pub fn sentence_at_cursor(
    text: &str,
    sentences: &[Sentence],
    config: &LlmConfig,
    cursor: usize,
) -> Option<CursorSentence> {
    let chars: Vec<char> = text.chars().collect();
    let sentence = sentences
        .iter()
        .find(|sentence| (sentence.span.start..=sentence.span.end).contains(&cursor))
        .or_else(|| {
            // A skipped sentence can start at the cursor.
            let before = sentences.iter().rfind(|s| s.span.end < cursor)?;
            let is_space = |c: &char| c.is_whitespace() && !is_line_break(*c);
            let next = chars.get(cursor..)?.iter().find(|c| !is_space(c));
            (chars[before.span.end..cursor].iter().all(is_space)
                && next.is_none_or(|c| is_line_break(*c)))
            .then_some(before)
        })?;
    let whole: Range<usize> = sentence.span.start..sentence.span.end;
    let last_line = chars[whole.clone()]
        .iter()
        .rposition(|c| is_line_break(*c))
        .map_or(whole.start, |i| whole.start + i + 1);
    // The period of "Dear Mr. Lee," ends a sentence too, so look at the whole line.
    let first_line = chars[..whole.start]
        .iter()
        .rposition(|c| is_line_break(*c))
        .map_or(0, |i| i + 1);
    let greeting: String = if last_line == whole.start {
        String::new()
    } else {
        chars[first_line..last_line].iter().collect()
    };
    if cursor < last_line
        || !greeting
            .split(is_line_break)
            .all(|line| line.trim().is_empty() || GREETING.is_match(line))
    {
        return None;
    }
    let start = last_line
        + chars[last_line..whole.end]
            .iter()
            .position(|c| !c.is_whitespace())?;
    let found: String = chars[start..whole.end].iter().collect();
    // The same conditions as in the check.
    let unfinished_is_sent = || {
        chars[whole.end..].iter().all(|c| c.is_whitespace())
            && ends_in_plain_prose(&chars[..whole.end].iter().collect::<String>())
    };
    (can_rewrite(&found)
        && count_words(&found) >= config.min_words
        && (sentence.complete || unfinished_is_sent()))
    .then(|| CursorSentence {
        span: Span::new(start, whole.end),
        text: found,
        checked: sentence.clone(),
    })
}

#[cfg(test)]
mod tests {
    use harper_core::Document;

    use super::*;

    /// The sentence at `|` in the text.
    fn found(text: &str) -> Option<String> {
        let cursor = text.chars().position(|c| c == '|').unwrap();
        let text = text.replacen('|', "", 1);
        let config = LlmConfig {
            complete_sentences_only: false,
            ..LlmConfig::default()
        };
        let document = Document::new_markdown_default_curated(&text);
        let sentences = crate::sentences(&document, &config);
        let at = sentence_at_cursor(&text, &sentences, &config, cursor)?;
        let chars: Vec<char> = text.chars().collect();
        let in_text: String = chars[at.span.start..at.span.end].iter().collect();
        assert_eq!(in_text, at.text);
        Some(at.text)
    }

    #[test]
    fn finds_the_sentence_at_the_cursor() {
        let first = Some("I met 同事 there today.".to_owned());
        let second = Some("We had lunch with Ann.".to_owned());
        for (text, expected) in [
            ("|I met 同事 there today. We had lunch with Ann.", &first),
            ("I met 同事 there today.| We had lunch with Ann.", &first),
            ("I met 同事 there today. |We had lunch with Ann.", &second),
            ("I met 同事 there today. We had lunch with Ann.|", &second),
            ("I met 同事 there today.  |", &first),
            ("I met 同事 there today.\n|", &None),
            ("I met 同事 there today. Ok|", &None),
            ("I met 同事 there today. |Ok.", &None),
            ("I met 同事 there today.  |\n\nOk.", &first),
            ("|", &None),
        ] {
            assert_eq!(&found(text), expected, "{text}");
        }
    }

    #[test]
    fn a_greeting_on_its_own_line_is_left_out() {
        let expected = Some("We had lunch with Ann.");
        for text in [
            "Hi Tom,\nWe had lunch| with Ann.",
            "Dear Ms Lee:\n|We had lunch with Ann.",
            "Dear Mr. Lee,\nWe had lunch| with Ann.",
            "Good morning all,\n  We had lunch with Ann.|",
        ] {
            assert_eq!(found(text).as_deref(), expected, "{text}");
        }
        assert_eq!(found("Hi there| Tom,\nWe had lunch with Ann."), None);
    }

    #[test]
    fn a_sentence_that_runs_over_lines_is_left_alone() {
        for text in [
            "We had lunch| with\nour friend Ann.",
            "Yesterday I met Tom and|\nI told him about it.",
            "Yesterday I met Tom and\nI told him| about it.",
            "We need at least\n3 people for| this.",
            "We had lunch with Tom,\nAnn and her| friend.",
            "Hi Tom,\nWe had lunch with\nAnn and her| friend.",
            "We had `lunch\nRoom` with| our friend Ann.",
            "Hey can you please\nsend me the file| today?",
            "Hi Tom thanks for\nthe lunch we had| yesterday.",
            "Hi all\nWe had lunch| with Ann.",
            "We met Mr. Lee,\nAnn and her| friend.",
            "We had\tlunch with| Ann.",
            "We had \u{fffc} lunch with| Ann.",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
    }

    #[test]
    fn unfinished_code_and_links_are_not_sent() {
        for text in [
            "Please run `export DEMO=abc123|\nThen open the page",
            "Hi Tom,\nPlease run| `export DEMO=abc123",
            "Please log in with password=abc123|",
            "We had lunch with Ann today|\nThen run `foo",
            "We had lunch with Ann today|\n\nSee you at the office tomorrow.",
            "Hi <code>\nTOKEN=abc123</code> is what I used| today.",
            "Hi <code>,\nTOKEN=abc123</code> is what I used| today.",
            "Hi [Tom,\nPRIVATE](https://example.org/x) had lunch| with us.",
        ] {
            assert_eq!(found(text), None, "{text}");
        }
        assert!(found("We had lunch with Ann today|").is_some());
        assert_eq!(found("We go|."), None);
    }
}
