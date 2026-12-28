//! Guards reject fixes that are probably harmful, even when the model is sure.
//!
//! Ported from Margin's `guards.ts` (MIT, see `THIRD_PARTY_NOTICES.md`).

use std::sync::LazyLock;

use regex::Regex;

use crate::diff::{Hunk, chinese};

/// Why a fix was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Rejection {
    /// The model removed, repeated or reordered a protected-span placeholder.
    Placeholders,
    /// The model's own reason says that nothing was wrong.
    SaysNoError,
    /// At least one edit has no reliable explanation.
    MissingReason,
    /// The fix changes text on both sides of a line break, so it cannot keep the break.
    LineBreak,
    /// The number of negation words changed.
    Negation,
    /// The numbers changed.
    Numbers,
    /// The quoted text changed.
    Quotes,
    /// The sequence of Markdown characters changed.
    Markdown,
    /// The Chinese characters changed. Chinese belongs only in the reasons.
    Chinese,
    /// The fix only adds or removes a serial comma, a style choice that Harper owns.
    HarperStyle,
    /// The fix changes too many words.
    EditRatio,
    /// The rewritten sentence is much longer or shorter than the original.
    Length,
}

static NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:not|no|never|none|nobody|nothing|nowhere|neither|nor|cannot)\b|n['’]t\b")
        .unwrap()
});
// Words that can say "not" in a rewritten sentence ("cannot do it" -> "is unable to do it"), and
// every English contraction with "not" written without its apostrophe, which a rewrite corrects.
static SOFT_NEGATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:(?:ai|am|are|ca|could|dare|did|do|does|had|has|have|is|may|might|must|need|ought|sha|should|used|was|were|wo|would)nt|without|unable|impossible|hardly|barely|scarcely|rarely|seldom|lack(?:s|ed|ing)?|fail(?:s|ed|ing|ure)?|refus(?:e|es|ed|ing|al)|declin(?:e|es|ed|ing)|avoid(?:s|ed|ing)?|prevent(?:s|ed|ing)?|prohibit(?:s|ed|ing)?|forbidden|unless|un(?:available|aware|likely|clear|certain|necessary|finished|happy|willing|successful)|in(?:correct|complete|valid|sufficient))\b",
    )
    .unwrap()
});
// Chinese words, with the Chinese punctuation between them.
static CHINESE_PART: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\p{Han}+(?:[，。、；：？！“”‘’（）《》…]+\p{Han}+)*").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+(?:[.,:/]\d+)*").unwrap());
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"\n]*"|“[^”\n]*”"#).unwrap());
// Markup characters that a grammar fix never needs to add or remove.
static MARKDOWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[*_~`\[\]<>|#]").unwrap());
static WORD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{L}\p{N}]+(?:['’]\p{L}+)*").unwrap());
static SAYS_NO_ERROR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bno (?:changes?|corrections?|errors?|fix(?:es)?) (?:are |is )?(?:needed|required|necessary|found)\b|\b(?:sentence|it|this) is (?:already )?(?:grammatically )?correct\b",
    )
    .unwrap()
});
static SERIAL_COMMA_CONTEXT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^,?\s+(?:and|or)\b").unwrap());

fn all<'a>(regex: &Regex, text: &'a str) -> Vec<&'a str> {
    regex.find_iter(text).map(|m| m.as_str()).collect()
}

/// The number of words in `text`.
pub fn count_words(text: &str) -> usize {
    WORD.find_iter(text).count()
}

/// Checks a fix. `hunks` are relative to `original` (in `char`s).
/// Returns why the fix is rejected, or `None` if the fix may be shown.
pub fn guard_fix(
    original: &str,
    fixed: &str,
    hunks: &[Hunk],
    max_edit_ratio: f64,
) -> Option<Rejection> {
    if all(&NEGATION, original).len() != all(&NEGATION, fixed).len() {
        return Some(Rejection::Negation);
    }
    if all(&NUMBER, original) != all(&NUMBER, fixed) {
        return Some(Rejection::Numbers);
    }
    if chinese(original) != chinese(fixed) {
        return Some(Rejection::Chinese);
    }
    if all(&QUOTED, original) != all(&QUOTED, fixed) {
        return Some(Rejection::Quotes);
    }
    if all(&MARKDOWN, original) != all(&MARKDOWN, fixed) {
        return Some(Rejection::Markdown);
    }

    let chars: Vec<char> = original.chars().collect();
    let slice = |start: usize, end: usize| chars[start..end].iter().collect::<String>();

    if !hunks.is_empty() && hunks.iter().all(|hunk| is_serial_comma(&chars, hunk)) {
        return Some(Rejection::HarperStyle);
    }

    let changed: usize = hunks
        .iter()
        .map(|hunk| count_words(&slice(hunk.start, hunk.end)).max(count_words(&hunk.replacement)))
        .sum();
    let total = count_words(original).max(1);

    if changed > 1 && changed as f64 / total as f64 > max_edit_ratio {
        return Some(Rejection::EditRatio);
    }

    None
}

/// Checks another way to say a whole sentence. It may change most words, but not what can be
/// recognized as a part of the meaning.
pub fn guard_rewrite(original: &str, rewrite: &str) -> Option<Rejection> {
    let negations = |text: &str| all(&NEGATION, text).len() + all(&SOFT_NEGATION, text).len();
    if negations(original) != negations(rewrite) {
        return Some(Rejection::Negation);
    }
    if all(&NUMBER, original) != all(&NUMBER, rewrite) {
        return Some(Rejection::Numbers);
    }
    if all(&CHINESE_PART, original) != all(&CHINESE_PART, rewrite) {
        return Some(Rejection::Chinese);
    }
    if all(&QUOTED, original) != all(&QUOTED, rewrite) {
        return Some(Rejection::Quotes);
    }
    if all(&MARKDOWN, original) != all(&MARKDOWN, rewrite) {
        return Some(Rejection::Markdown);
    }
    let (before, after) = (count_words(original), count_words(rewrite));
    (after > before * 2 + 6 || after * 4 < before).then_some(Rejection::Length)
}

/// True when the model's reason says that nothing was wrong ("No changes needed."),
/// although it changed the sentence. Such a change is a polish, not a fix.
pub fn says_no_error(why: &str) -> bool {
    SAYS_NO_ERROR.is_match(why)
}

/// A hunk that only adds or removes the comma before "and" or "or".
fn is_serial_comma(original: &[char], hunk: &Hunk) -> bool {
    let removed: String = original[hunk.start..hunk.end].iter().collect();
    let removed = removed.trim();
    let added = hunk.replacement.trim();
    let comma_only = (removed.is_empty() && added == ",") || (removed == "," && added.is_empty());
    let after: String = original[hunk.end..].iter().collect();

    comma_only && SERIAL_COMMA_CONTEXT.is_match(&after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::to_hunks;

    fn check(original: &str, fixed: &str) -> Option<Rejection> {
        guard_fix(original, fixed, &to_hunks(original, fixed), 0.35)
    }

    #[test]
    fn accepts_a_normal_fix() {
        assert_eq!(
            check("She have three children.", "She has three children."),
            None
        );
    }

    #[test]
    fn rejects_a_negation_change() {
        assert_eq!(
            check("I don't like the new design.", "I like the new design."),
            Some(Rejection::Negation)
        );
    }

    #[test]
    fn accepts_a_contraction_that_keeps_the_negation() {
        assert_eq!(
            check("He don't like coffee.", "He doesn't like coffee."),
            None
        );
    }

    #[test]
    fn rejects_swapped_numbers() {
        assert_eq!(
            check("Send 2 to A and 3 to B.", "Send 3 to A and 2 to B."),
            Some(Rejection::Numbers)
        );
    }

    #[test]
    fn rejects_changed_numbers() {
        assert_eq!(
            check("We was there 3 times.", "We were there 4 times."),
            Some(Rejection::Numbers)
        );
    }

    #[test]
    fn rejects_changed_quotes() {
        assert_eq!(
            check(
                r#"He said "we was late" again."#,
                r#"He said "we were late" again."#
            ),
            Some(Rejection::Quotes)
        );
    }

    #[test]
    fn rejects_added_or_lost_chinese() {
        assert_eq!(
            check("This are a comma.", "This is a comma (逗号)."),
            Some(Rejection::Chinese)
        );
        assert_eq!(
            check("I goed to 北京 yesterday.", "I went to Beijing yesterday."),
            Some(Rejection::Chinese)
        );
        assert_eq!(
            check("I goed to 北京 yesterday.", "I went to 北京 yesterday."),
            None
        );
    }

    #[test]
    fn rejects_leaked_markdown() {
        assert_eq!(
            check("This are important.", "This is **important**."),
            Some(Rejection::Markdown)
        );
    }

    #[test]
    fn rejects_serial_comma_only() {
        assert_eq!(
            check(
                "We need eggs, milk and bread.",
                "We need eggs, milk, and bread."
            ),
            Some(Rejection::HarperStyle)
        );
    }

    #[test]
    fn rejects_a_rewrite() {
        assert_eq!(
            check(
                "The meeting was long and boring.",
                "The lengthy meeting bored everyone."
            ),
            Some(Rejection::EditRatio)
        );
    }

    #[test]
    fn counts_words_like_margin() {
        assert_eq!(count_words("I don't know, it's 2026!"), 5);
    }

    #[test]
    fn detects_no_error_reasons() {
        assert!(says_no_error("No changes needed."));
        assert!(says_no_error("The sentence is already correct."));
        assert!(!says_no_error("Plural subject takes a plural verb."));
    }
}
