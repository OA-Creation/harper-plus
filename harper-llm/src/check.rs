//! The check pipeline without I/O: prepare a request for a batch of sentences,
//! then turn the answer into one [`Outcome`] per sentence.

use std::collections::HashSet;
use std::ops::Range;

use anyhow::Result;
use harper_core::Dialect;

use crate::LlmConfig;
use crate::diff::{Hunk, anchor_insertion, apply_hunks, chinese, is_chinese, to_hunks, tokenize};
use crate::fix_all::is_line_break;
use crate::guards::{Rejection, guard_fix, says_no_error};
use crate::mask::{Masked, mask, protected_ranges, unmask};
use crate::prompt::{keep_words_note, system_prompt, user_prompt};
use crate::response::{Change, Fix, parse_answer};

/// One suggested change inside a sentence. Offsets are `char`s, relative to the sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentenceFix {
    pub start: usize,
    pub end: usize,
    pub replacement: String,
    /// "grammar", "word", "punctuation", "clarity" or "redundancy".
    pub kind: String,
    pub why: String,
}

/// The result of the check for one sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The model did not change the sentence.
    Correct,
    /// The model flagged the sentence but returned it unchanged (or changed only whitespace).
    /// The caller should ask once more for this sentence alone, with
    /// [`crate::prompt::ECHO_NOTE`], and treat a second echo as [`Outcome::Correct`].
    Echo,
    /// The model changed the sentence and the change passed all guards.
    Fixed(Vec<SentenceFix>),
    /// The model changed the sentence, but a guard rejected the change.
    Rejected(Rejection),
    /// The answer stopped before it said anything about the sentence.
    Unanswered,
}

/// A request for one batch, and what is needed to read its answer.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub sentences: Vec<String>,
    pub masked: Vec<Masked>,
    pub system: String,
    pub user: String,
}

/// Masks the sentences and builds the request body.
/// `note` is added after the sentences (see [`crate::prompt::ECHO_NOTE`]), after the list of
/// the user dictionary words in the sentences (see [`crate::prompt::KEEP_WORDS_NOTE`]).
pub fn prepare(
    config: &LlmConfig,
    dialect: Dialect,
    sentences: Vec<String>,
    note: Option<&str>,
) -> Prepared {
    let masked: Vec<Masked> = sentences.iter().map(|sentence| mask(sentence)).collect();
    let masked_texts: Vec<String> = masked.iter().map(|m| m.text.clone()).collect();
    let user_words = masked_texts
        .iter()
        .flat_map(|sentence| config.user_words_in(sentence))
        .fold(Vec::new(), |mut words, word| {
            if !words.contains(&word) {
                words.push(word);
            }
            words
        });
    let mut user = user_prompt(&masked_texts);
    for note in keep_words_note(&user_words)
        .as_deref()
        .into_iter()
        .chain(note)
    {
        user.push_str("\n\n");
        user.push_str(note);
    }

    Prepared {
        sentences,
        masked,
        system: system_prompt(dialect),
        user,
    }
}

/// Reads the assistant text and returns one outcome per sentence,
/// in the order of [`Prepared::sentences`].
///
/// Unknown ids are ignored. If the model returns the same id twice, the first fix wins.
pub fn interpret(
    prepared: &Prepared,
    config: &LlmConfig,
    response_body: &str,
) -> Result<Vec<Outcome>> {
    let answer = parse_answer(response_body)?;
    let without_fix = if answer.cut_off {
        Outcome::Unanswered
    } else {
        Outcome::Correct
    };
    let mut outcomes = vec![without_fix; prepared.sentences.len()];
    let mut seen = HashSet::new();

    for fix in answer.fixes {
        let Some(index) = fix.id.checked_sub(1).filter(|&i| i < outcomes.len()) else {
            continue;
        };
        if !seen.insert(index) {
            continue;
        }

        outcomes[index] = evaluate(
            &prepared.sentences[index],
            &prepared.masked[index],
            &fix,
            config.max_edit_ratio,
        );
    }

    Ok(outcomes)
}

/// Checks one fix against its original sentence.
///
/// The model sometimes adds a final period without a reason, although the prompt forbids it.
/// That period is dropped when all other changes have their own reasons.
pub fn evaluate(original: &str, masked: &Masked, fix: &Fix, max_edit_ratio: f64) -> Outcome {
    let outcome = evaluate_text(original, masked, fix, max_edit_ratio);
    if outcome != Outcome::Rejected(Rejection::MissingReason)
        || original
            .trim_end()
            .ends_with(['.', '!', '?', ',', ';', ':', '…'])
    {
        return outcome;
    }
    let Some(text) = fix.text.trim_end().strip_suffix('.') else {
        return outcome;
    };

    let without_period = Fix {
        text: text.to_owned(),
        // The reason of the sentence can be about the period.
        why: String::new(),
        ..fix.clone()
    };
    match evaluate_text(original, masked, &without_period, max_edit_ratio) {
        Outcome::Fixed(fixes) => Outcome::Fixed(fixes),
        _ => outcome,
    }
}

fn evaluate_text(original: &str, masked: &Masked, fix: &Fix, max_edit_ratio: f64) -> Outcome {
    let Some(mut fixed) = unmask(&fix.text, &masked.originals) else {
        return Outcome::Rejected(Rejection::Placeholders);
    };

    // The prompt joins the lines of a sentence, so the answer has a space where the original has
    // a line break. Each break becomes one space here: the offsets stay the same.
    let one_line = original.replace(is_line_break, " ");
    fixed = fixed.replace(is_line_break, " ");
    let changes_chinese = chinese(original) != chinese(&fixed);
    if changes_chinese {
        let Some(kept) = without_chinese_edits(&one_line, to_hunks(&one_line, &fixed)) else {
            return Outcome::Rejected(Rejection::Chinese);
        };
        fixed = apply_hunks(&one_line, &kept);
    }
    let spaced = with_original_spaces(&one_line, &fixed);
    let changes_spaces = spaced != fixed;
    fixed = spaced;
    let hunks = to_hunks(&one_line, &fixed);
    if hunks.is_empty() {
        return if says_no_error(&fix.why) {
            Outcome::Correct
        } else {
            Outcome::Echo
        };
    }

    if says_no_error(&fix.why) {
        return Outcome::Rejected(Rejection::SaysNoError);
    }
    if let Some(rejection) = guard_fix(original, &fixed, &hunks, max_edit_ratio) {
        return Outcome::Rejected(rejection);
    }

    let changes: Vec<Change> = fix
        .changes
        .iter()
        .map(|change| Change {
            old: unmask_part(&change.old, &masked.originals),
            new: unmask_part(&change.new, &masked.originals),
            ..change.clone()
        })
        // A reason about the Chinese or about spaces explains none of the other edits.
        .filter(|change| {
            chinese(&change.old) == chinese(&change.new)
                && !to_hunks(&change.old, &change.new).is_empty()
        })
        .collect();
    // The reason of the sentence can be about the Chinese too, or the spaces beside it.
    let why = if changes_chinese || changes_spaces {
        ""
    } else {
        fix.why.trim()
    };
    let fixes = explained_fixes(&one_line, hunks, &changes, &fix.kind, why);
    if edits_protected(original, &fixes) {
        return Outcome::Rejected(Rejection::Placeholders);
    }
    if edits_line_break(original, &fixes) {
        return Outcome::Rejected(Rejection::LineBreak);
    }
    // Edits beside one Chinese word are joined, so look at what is really shown.
    if chinese(&apply_fixes(original, &fixes)) != chinese(original) {
        return Outcome::Rejected(Rejection::Chinese);
    }

    if fixes
        .iter()
        .any(|f| f.why.is_empty() || says_no_error(&f.why))
    {
        Outcome::Rejected(Rejection::MissingReason)
    } else if fixes.is_empty() {
        Outcome::Correct
    } else {
        Outcome::Fixed(fixes)
    }
}

/// `fixed` with the spaces between its Chinese and the words next to it as they are in `original`.
/// Both must have the same Chinese. A comma or another mark that was added or removed there stays
/// so, but a lost space comes back after it.
pub fn with_original_spaces(original: &str, fixed: &str) -> String {
    // Everything between each Chinese character and the word before or after it. What is between
    // two Chinese characters belongs to the first one.
    let gaps = |chars: &[char]| -> Vec<[Option<Range<usize>>; 2]> {
        let is_gap = |c: &&char| !c.is_alphanumeric() && !is_chinese(**c);
        (0..chars.len())
            .filter(|&i| is_chinese(chars[i]))
            .map(|i| {
                let start = i - chars[..i].iter().rev().take_while(is_gap).count();
                let end = i + 1 + chars[i + 1..].iter().take_while(is_gap).count();
                let after_chinese = start > 0 && is_chinese(chars[start - 1]);
                [(!after_chinese).then_some(start..i), Some(i + 1..end)]
            })
            .collect()
    };
    let old: Vec<char> = original.chars().collect();
    let new: Vec<char> = fixed.chars().collect();
    let old_gaps = gaps(&old).into_iter().flatten();
    let new_gaps = gaps(&new).into_iter().flatten();

    let hunks: Vec<Hunk> = old_gaps
        .zip(new_gaps)
        .filter_map(|(old_gap, new_gap)| {
            let (old_gap, new_gap) = (old_gap?, new_gap?);
            // At one end of the sentence there is no word, so nothing to keep a space from.
            let at_end = |gap: &Range<usize>, len: usize| gap.start == 0 || gap.end == len;
            if at_end(&old_gap, old.len()) != at_end(&new_gap, new.len()) {
                return None;
            }
            let (before, after) = (&old[old_gap], &new[new_gap.clone()]);
            let is_space = |c: &&char| c.is_whitespace();
            let marks = |gap: &[char]| -> String { gap.iter().filter(|c| !is_space(c)).collect() };
            let replacement = if marks(before) == marks(after) {
                before.iter().collect()
            } else if before.iter().any(|c| is_space(&c))
                && new_gap.end < new.len()
                && after.iter().all(|c| ",.;:!?".contains(*c))
            {
                marks(after) + " "
            } else {
                return None;
            };
            Some(Hunk {
                start: new_gap.start,
                end: new_gap.end,
                replacement,
            })
        })
        .collect();
    apply_hunks(fixed, &hunks)
}

/// The edits that leave the Chinese in `original` alone. `None` when there are none, or when one
/// of them may need an edit of the Chinese: the words of a translation can move to another place
/// ("We met yesterday 在公司" -> "We met at work yesterday").
fn without_chinese_edits(original: &str, hunks: Vec<Hunk>) -> Option<Vec<Hunk>> {
    let chars: Vec<char> = original.chars().collect();
    let slice = |start: usize, end: usize| chars[start..end].iter().collect::<String>();
    let words = |text: &str| -> Vec<String> {
        tokenize(text)
            .into_iter()
            .map(|token| token.to_lowercase())
            .filter(|token| token.chars().any(char::is_alphanumeric))
            .collect()
    };
    let content_words = |text: &str| -> Vec<String> {
        let mut words = words(text);
        words.retain(|word| !matches!(word.as_str(), "a" | "an" | "the"));
        words
    };

    let (dropped, kept): (Vec<Hunk>, Vec<Hunk>) = hunks
        .into_iter()
        .partition(|hunk| chinese(&slice(hunk.start, hunk.end)) != chinese(&hunk.replacement));
    let dropped_words: Vec<String> = dropped
        .iter()
        .flat_map(|hunk| content_words(&(slice(hunk.start, hunk.end) + " " + &hunk.replacement)))
        .collect();

    let independent = kept.iter().all(|hunk| {
        let old = content_words(&slice(hunk.start, hunk.end));
        let new = content_words(&hunk.replacement);
        old.len() == new.len()
            && !old.iter().chain(&new).any(|word| dropped_words.contains(word))
            // An article depends on the next word, also across a quotation mark.
            && dropped.iter().all(|other| {
                let between = if hunk.end <= other.start {
                    slice(hunk.end, other.start)
                } else {
                    slice(other.end, hunk.start)
                };
                !words(&between).is_empty()
            })
    });
    (independent && !kept.is_empty()).then_some(kept)
}

/// True when a fix replaces text with a line break, or adds one. The other fixes of the sentence
/// can depend on it (a word that moves to another line), so they must not be shown alone.
fn edits_line_break(original: &str, fixes: &[SentenceFix]) -> bool {
    let chars: Vec<char> = original.chars().collect();
    fixes.iter().any(|fix| {
        fix.replacement.contains(is_line_break)
            || chars[fix.start..fix.end].iter().any(|c| is_line_break(*c))
    })
}

/// True when a fix changes protected text. The diff sees the restored text, so it can match a
/// word inside protected text with the same word outside it. A fix may still touch protected
/// text to insert something directly before or after it (see [`anchor_insertion`]).
fn edits_protected(original: &str, fixes: &[SentenceFix]) -> bool {
    let chars: Vec<char> = original.chars().collect();
    let to_chars = |byte: usize| original[..byte].chars().count();

    protected_ranges(original).into_iter().any(|range| {
        let (start, end) = (to_chars(range.start), to_chars(range.end));
        fixes
            .iter()
            .filter(|fix| fix.start < end && fix.end > start)
            .any(|fix| {
                let old: String = chars[fix.start..fix.end].iter().collect();
                let inserts_before = fix.start <= start && fix.replacement.ends_with(&old);
                let inserts_after = fix.end >= end && fix.replacement.starts_with(&old);
                !inserts_before && !inserts_after
            })
    })
}

/// The text after `fixes` (with offsets into `text`).
pub fn apply_fixes(text: &str, fixes: &[SentenceFix]) -> String {
    let hunks: Vec<Hunk> = fixes
        .iter()
        .map(|fix| Hunk {
            start: fix.start,
            end: fix.end,
            replacement: fix.replacement.clone(),
        })
        .collect();
    apply_hunks(text, &hunks)
}

/// Joins the fixes of two checks of one sentence: `first` are the fixes of `original`,
/// `second` the fixes of the sentence after `first`. Each fix of the result keeps the reason
/// of the change it comes from.
///
/// Returns `None` when the joined change does not pass the guards: then only `first` counts.
pub fn combine(
    original: &str,
    first: &[SentenceFix],
    second: &[SentenceFix],
    max_edit_ratio: f64,
) -> Option<Outcome> {
    let corrected = apply_fixes(original, first);
    let fixed = apply_fixes(&corrected, second);
    let hunks = to_hunks(original, &fixed);
    if hunks.is_empty() {
        return Some(Outcome::Correct);
    }
    if guard_fix(original, &fixed, &hunks, max_edit_ratio).is_some() {
        return None;
    }

    let as_changes = |text: &str, fixes: &[SentenceFix]| -> Vec<Change> {
        let chars: Vec<char> = text.chars().collect();
        fixes
            .iter()
            .filter(|fix| fix.end <= chars.len())
            .map(|fix| Change {
                old: chars[fix.start..fix.end].iter().collect(),
                new: fix.replacement.clone(),
                kind: fix.kind.clone(),
                why: fix.why.clone(),
            })
            .collect()
    };
    let changes = [as_changes(original, first), as_changes(&corrected, second)].concat();
    let kind = first
        .first()
        .map(|fix| fix.kind.as_str())
        .unwrap_or_default();
    let mut fixes = explained_fixes(original, hunks, &changes, kind, "");
    // The changes above have lost their places. A fix of either check keeps its own reason.
    let known: Vec<SentenceFix> = second
        .iter()
        .filter_map(|fix| before_fixes(fix, first))
        .chain(first.iter().cloned())
        .collect();
    for fix in &mut fixes {
        if let Some(same) = known.iter().find(|known| {
            (known.start, known.end, &known.replacement) == (fix.start, fix.end, &fix.replacement)
        }) {
            *fix = same.clone();
        }
    }

    if fixes.iter().any(|f| f.why.is_empty())
        || edits_protected(original, &fixes)
        || edits_line_break(original, &fixes)
    {
        return None;
    }
    Some(if fixes.is_empty() {
        Outcome::Correct
    } else {
        Outcome::Fixed(fixes)
    })
}

/// `fix`, a fix of the sentence after `first`, with its offsets in the sentence before `first`.
/// `None` when it changes text that `first` changed.
fn before_fixes(fix: &SentenceFix, first: &[SentenceFix]) -> Option<SentenceFix> {
    let (mut start, mut end) = (fix.start, fix.end);
    // Each fix of `first`: its start in the corrected sentence, its new and its old length.
    let mut shifted: Vec<(usize, usize, usize)> = Vec::new();
    let (mut added, mut removed) = (0, 0);
    for fix in first {
        let new_len = fix.replacement.chars().count();
        shifted.push((fix.start + added - removed, new_len, fix.end - fix.start));
        added += new_len;
        removed += fix.end - fix.start;
    }
    for (at, new_len, old_len) in shifted.into_iter().rev() {
        if at + new_len <= start {
            start = start - new_len + old_len;
            end = end - new_len + old_len;
        } else if at < end {
            return None;
        }
    }
    Some(SentenceFix {
        start,
        end,
        ..fix.clone()
    })
}

// The diff bridges whitespace. Split adjacent substitutions only when
// every pair has its own explanation and the separators are unchanged.
// A pair can be a part of a longer change ("house," -> "house;" explains "," -> ";"),
// unless one change explains the whole hunk.
fn split_adjacent(original: &str, hunk: Hunk, changes: &[Change]) -> Vec<Hunk> {
    let chars: Vec<char> = original.chars().collect();
    let slice = |start: usize, end: usize| chars[start..end].iter().collect::<String>();
    let old = slice(hunk.start, hunk.end);
    let explained_whole = change_of(&old, &hunk.replacement, changes).is_some();
    let mut old = tokenize(&old);
    let new = tokenize(&hunk.replacement);
    // Punctuation added after the word before the hunk: " its" -> ", it's".
    if old.len() >= 2 && new.len() == old.len() + 1 && old[0].trim().is_empty() && old[0] == new[1]
    {
        old.insert(0, String::new());
    }
    if old.len() < 3 || old.len() != new.len() {
        return vec![hunk];
    }

    let mut start = hunk.start;
    let mut parts = Vec::new();
    for (before, after) in old.iter().zip(new) {
        let end = start + before.chars().count();
        if *before != after {
            if (before.trim().is_empty() && !before.is_empty()) || after.trim().is_empty() {
                return vec![hunk];
            }
            parts.push(Hunk {
                start,
                end,
                replacement: after,
            });
        }
        start = end;
    }

    let exact = |part: &Hunk| {
        let old = slice(part.start, part.end);
        !old.is_empty()
            && changes
                .iter()
                .any(|c| c.old == old && c.new == part.replacement)
    };
    let explained = |part: &Hunk| {
        let raw = part;
        let part = anchor_insertion(original, raw.clone());
        // An addition cannot be shown on a word that another part replaces.
        let is_free = parts
            .iter()
            .all(|other| other == raw || other.end <= part.start || part.end <= other.start);
        part.start < part.end
            && is_free
            && change_of(&slice(part.start, part.end), &part.replacement, changes)
                .is_some_and(has_reason)
    };
    if parts.iter().all(exact) || (!explained_whole && parts.iter().all(explained)) {
        parts
    } else {
        vec![hunk]
    }
}

/// Turns the diff hunks of `original` into fixes, each with the kind and the reason of the
/// change that it belongs to (see [`change_of`]). A hunk without a change gets `kind`, and
/// `why` only when it is the only hunk.
fn explained_fixes(
    original: &str,
    hunks: Vec<Hunk>,
    changes: &[Change],
    kind: &str,
    why: &str,
) -> Vec<SentenceFix> {
    let original_chars: Vec<char> = original.chars().collect();
    // The text that each hunk replaces before `anchor_insertion` adds a word to it: the
    // model's change does not always contain that word.
    let hunks: Vec<_> = hunks
        .into_iter()
        .flat_map(|hunk| {
            let parts = split_adjacent(original, hunk, changes);
            let split = parts.len() > 1;
            parts.into_iter().map(move |part| (split, part))
        })
        .map(|(split, hunk)| {
            let old: String = original_chars[hunk.start..hunk.end].iter().collect();
            let raw = (old, hunk.replacement.clone());
            (split, hunk.start, raw, anchor_insertion(original, hunk))
        })
        .filter(|(_, _, _, hunk)| hunk.start < hunk.end)
        .collect();
    let only_one = hunks.len() == 1;
    let edits: Vec<Hunk> = hunks
        .iter()
        .map(|(_, at, (old, new), _)| Hunk {
            start: *at,
            end: at + old.chars().count(),
            replacement: new.clone(),
        })
        .collect();

    hunks
        .into_iter()
        .map(|(split, at, (raw_old, raw_new), hunk)| {
            let old: String = original_chars[hunk.start..hunk.end].iter().collect();
            let raw = || change_of(&raw_old, &raw_new, changes);
            let anchored = || change_of(&old, &hunk.replacement, changes);
            // A split needs a reason for the anchored text: "," alone also matches the change of
            // another comma.
            let split_addition = split && raw_old.is_empty();
            let placed = (!only_one && !split_addition)
                .then(|| change_at(original, at, &edits, changes))
                .flatten();
            let change = if split_addition {
                anchored()
            } else if placed.is_some() {
                placed.as_ref()
            } else {
                raw().or_else(anchored)
            };
            let (kind, why) = match change {
                Some(change) => (
                    non_empty_or(&change.kind, kind),
                    non_empty_or(change.why.trim(), if only_one { why } else { "" }),
                ),
                // The reason of the sentence surely belongs to its only change. With more
                // changes, it can be the reason of another change.
                None if only_one => (kind.to_owned(), why.to_owned()),
                None => (kind.to_owned(), String::new()),
            };
            // One change of the model can remove a word and fix the punctuation after it.
            let removes_words =
                raw_new.trim().is_empty() && raw_old.contains(char::is_alphanumeric);
            let kind = if removes_words && kind == "punctuation" {
                "redundancy".to_owned()
            } else {
                kind
            };
            SentenceFix {
                start: hunk.start,
                end: hunk.end,
                replacement: hunk.replacement,
                kind,
                why,
            }
        })
        .fold(Vec::new(), |mut fixes: Vec<SentenceFix>, fix| {
            match fixes.last_mut() {
                // Text inserted before and after one word: both fixes replace that word.
                Some(last) if (last.start, last.end) == (fix.start, fix.end) => {
                    let word: String = original_chars[fix.start..fix.end].iter().collect();
                    let after = fix.replacement.strip_prefix(&word).unwrap_or_default();
                    last.replacement.push_str(after);
                    last.why = join_reasons(&last.why, &fix.why);
                }
                _ => fixes.push(fix),
            }
            fixes
        })
}

fn has_reason(change: &Change) -> bool {
    !change.why.trim().is_empty() && !says_no_error(&change.why)
}

/// The tokens of `text` without whitespace, each with its end in `char`s.
fn words_with_ends(text: &str) -> Vec<(String, usize)> {
    let mut end = 0;
    let mut words = Vec::new();
    for token in tokenize(text) {
        end += token.chars().count();
        if !token.trim().is_empty() {
            words.push((token, end));
        }
    }
    words
}

/// The change that explains the edit of `edits` that starts at `at`. Many changes can contain a
/// short edit like "a" -> "an", so the place of the change decides. A change whose old words are
/// not in the sentence counts only when no other edit is the same. When all matching changes can
/// belong to another place, the reason only says what is wrong. `None` when no change with a
/// reason contains the edit.
fn change_at(original: &str, at: usize, edits: &[Hunk], changes: &[Change]) -> Option<Change> {
    let changes: Vec<Change> = changes.iter().filter(|c| has_reason(c)).cloned().collect();
    let words = words_with_ends(original);
    // An edit as the number of words before it, its old words and its new text.
    let describe = |words: &[(String, usize)], hunk: &Hunk| {
        let before = words.iter().filter(|(_, end)| *end <= hunk.start).count();
        let old: Vec<String> = words[before..]
            .iter()
            .take_while(|(_, end)| *end <= hunk.end)
            .map(|(word, _)| word.clone())
            .collect();
        (before, old, hunk.replacement.trim().to_owned())
    };
    let edits: Vec<_> = edits
        .iter()
        .map(|hunk| (hunk.start, describe(&words, hunk)))
        .collect();
    let (_, (at, old, new)) = edits.iter().find(|(start, _)| *start == at)?;
    let same: Vec<usize> = edits
        .iter()
        .filter(|(_, (_, other_old, other_new))| (other_old, other_new) == (old, new))
        .map(|(_, (at, _, _))| *at)
        .collect();
    let old_text = old.join(" ");
    let matching = change_of(&old_text, new, &changes)?;

    let (mut here, mut unknown) = (Vec::new(), Vec::new());
    for change in &changes {
        let change_words = words_with_ends(&change.old);
        let own: Vec<_> = to_hunks(&change.old, &change.new)
            .iter()
            .map(|hunk| describe(&change_words, hunk))
            .collect();
        let is_same = |(_, own_old, own_new): &&(usize, Vec<String>, String)| {
            own_old == old && own_new == new
        };
        let has_same = own.iter().any(|edit| is_same(&edit));
        // The change can join this edit with the words next to it. Not for an addition or a
        // deletion: the change can have the same word for another reason.
        let covers = |(start, own_old, own_new): &(usize, Vec<String>, String), offset: usize| {
            let edit = Change {
                old: own_old.join(" "),
                new: own_new.clone(),
                ..change.clone()
            };
            !has_same
                && !old.is_empty()
                && !new.is_empty()
                && *start <= offset
                && offset + old.len() <= start + own_old.len()
                && change_of(&old_text, new, &[edit]).is_some()
        };
        let places: Vec<usize> = (0..words.len())
            .filter(|_| !change_words.is_empty())
            .filter(|&i| {
                words[i..].len() >= change_words.len()
                    && words[i..]
                        .iter()
                        .zip(&change_words)
                        .all(|(a, b)| a.0 == b.0)
            })
            .collect();
        let edits_at = |at: usize| {
            places.iter().filter(|&&place| place <= at).any(|place| {
                let offset = at - place;
                own.iter()
                    .any(|edit| is_same(&edit) && edit.0 == offset || covers(edit, offset))
            })
        };

        if places.is_empty() && has_same {
            unknown.push(change.clone());
        } else if edits_at(*at)
            // Repeated words: the change can belong to any of the places.
            && (places.len() == 1
                || same.iter().filter(|&&at| edits_at(at)).count() == 1
                // The reason is about the word itself, so it is right at every place.
                || !old.is_empty()
                    && change_words.len() == old.len()
                    && (change.kind == "word" || old_text.to_lowercase() == new.to_lowercase()))
        {
            here.push(change.clone());
        }
    }

    let found = change_of(&old_text, new, &here).or_else(|| {
        (same.len() == 1)
            .then(|| change_of(&old_text, new, &unknown))
            .flatten()
    });
    if let Some(change) = found {
        return Some(name_removed_words(change, &old_text, new));
    }
    Some({
        let why = if old.is_empty() && new == "," {
            "A comma (逗号) is missing here.\n这里缺一个逗号。".to_owned()
        } else if old.is_empty() {
            format!("\"{new}\" is missing here.\n这里缺少 {new}。")
        } else if new.is_empty() {
            format!("\"{old_text}\" is not needed here.\n这里不需要 {old_text}。")
        } else {
            format!("\"{old_text}\" should be \"{new}\" here.\n这里应把 {old_text} 改成 {new}。")
        };
        Change {
            why,
            ..matching.clone()
        }
    })
}

/// `change` with a reason for the removal of `old`. When the change also does other things, its
/// reason can leave out the removed words: such a line only says that they are not needed. The
/// English line must quote them, because words like "the" are in many reasons. Words that move
/// to another place keep the reason.
fn name_removed_words(change: &Change, old: &str, new: &str) -> Change {
    // Without punctuation: a word can move away from its comma.
    let words = |text: &str| -> Vec<String> {
        words_with_ends(text)
            .into_iter()
            .map(|(word, _)| word)
            .filter(|word| word.contains(char::is_alphanumeric))
            .collect()
    };
    let removed = words(&old.to_lowercase());
    let count = |text: &str| {
        words(&text.to_lowercase())
            .windows(removed.len())
            .filter(|window| *window == removed)
            .count()
    };
    if !new.is_empty()
        || removed.is_empty()
        || to_hunks(&change.old, &change.new).len() < 2
        || count(&change.new) >= count(&change.old)
    {
        return change.clone();
    }

    let (why, zh) = change.why.split_once('\n').unwrap_or((&change.why, ""));
    let old = words(old).join(" ");
    let mut quoted = why.split(['"', '“', '”']).skip(1).step_by(2);
    let why = if quoted.any(|part| count(part) > 0) {
        why.to_owned()
    } else {
        format!("\"{old}\" is not needed here.")
    };
    let zh = if count(zh) > 0 {
        zh.to_owned()
    } else {
        format!("这里不需要 {old}。")
    };
    Change {
        why: format!("{why}\n{zh}"),
        ..change.clone()
    }
}

/// Joins two reasons that can each have a Chinese line. Without one of them, the fix counts as
/// unexplained.
fn join_reasons(first: &str, second: &str) -> String {
    if first == second {
        return first.to_owned();
    }
    if [first, second]
        .iter()
        .any(|why| why.is_empty() || says_no_error(why))
    {
        return String::new();
    }
    let (first, first_zh) = first.split_once('\n').unwrap_or((first, ""));
    let (second, second_zh) = second.split_once('\n').unwrap_or((second, ""));
    format!("{first} {second}\n{first_zh}{second_zh}")
        .trim_end()
        .to_owned()
}

fn non_empty_or(value: &str, fallback: &str) -> String {
    if value.is_empty() { fallback } else { value }.to_owned()
}

/// Replaces the placeholders in a part of a masked sentence. Unlike [`unmask`], the part
/// does not need to have all placeholders.
fn unmask_part(text: &str, originals: &[String]) -> String {
    originals
        .iter()
        .enumerate()
        .fold(text.to_owned(), |text, (i, original)| {
            text.replace(&format!("⟦{i}⟧"), original)
        })
}

/// The change of the model that a diff hunk belongs to: the hunk replaces `old` with `new`.
///
/// A change matches when its old words contain the old words of the hunk, and its new words
/// contain the new words of the hunk (whole tokens, case ignored). One change can cover
/// several hunks, for example a moved phrase. An exact match wins, then the shortest change.
pub fn change_of<'a>(old: &str, new: &str, changes: &'a [Change]) -> Option<&'a Change> {
    let words = |text: &str| -> Vec<String> {
        tokenize(text)
            .into_iter()
            .filter(|token| !token.trim().is_empty())
            .map(|token| token.to_lowercase())
            .collect()
    };
    let contains = |outer: &[String], inner: &[String]| {
        inner.is_empty() || outer.windows(inner.len()).any(|window| window == inner)
    };
    let (old, new) = (words(old), words(new));
    if old.is_empty() && new.is_empty() {
        return None;
    }

    let candidates: Vec<(&Change, Vec<String>, Vec<String>)> = changes
        .iter()
        .map(|change| (change, words(&change.old), words(&change.new)))
        .filter(|(_, change_old, change_new)| {
            contains(change_old, &old) && contains(change_new, &new)
        })
        .collect();

    candidates
        .iter()
        .find(|(_, change_old, change_new)| *change_old == old && *change_new == new)
        .or_else(|| {
            candidates
                .iter()
                .min_by_key(|(_, change_old, change_new)| change_old.len() + change_new.len())
        })
        .map(|(change, _, _)| *change)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn completion(fixes: Value) -> String {
        json!({"fixes": fixes}).to_string()
    }

    fn apply(sentence: &str, outcome: &Outcome) -> String {
        if let Outcome::Fixed(fixes) = outcome {
            apply_fixes(sentence, fixes)
        } else {
            sentence.to_owned()
        }
    }
    /// The reasons of the fixes of `sentence` for one model fix.
    fn reasons(sentence: &str, fix: Value) -> Vec<(String, String, String)> {
        let fix: Fix = serde_json::from_value(fix).unwrap();
        let Outcome::Fixed(fixes) = evaluate(sentence, &mask(sentence), &fix, 1.0) else {
            panic!("not fixed");
        };
        let chars: Vec<char> = sentence.chars().collect();
        fixes
            .into_iter()
            .map(|f| (chars[f.start..f.end].iter().collect(), f.kind, f.why))
            .collect()
    }

    #[test]
    fn each_fix_gets_the_reason_of_its_own_change() {
        // The case from the suggestion log: the reason of the spelling fix was shown on the
        // two fixes of the moved phrase too.
        let sentence = "run a few times the tests job on the pr to ensure no flackiness.";
        let fix = json!({
            "id": 1,
            "text": "run the tests job a few times on the pr to ensure no flakiness.",
            "kind": "word",
            "why": "Corrected 'flackiness' to 'flakiness'.",
            "changes": [
                { "old": "run a few times the tests job", "new": "run the tests job a few times", "kind": "clarity", "why": "Better word order." },
                { "old": "flackiness", "new": "flakiness", "kind": "word", "why": "Spelling." },
            ],
        });

        let reasons = reasons(sentence, fix);

        assert_eq!(reasons.len(), 3);
        assert_eq!(reasons[0].1, "clarity");
        assert_eq!(reasons[0].2, "Better word order.");
        assert_eq!(reasons[1].1, "clarity");
        assert_eq!(reasons[1].2, "Better word order.");
        assert_eq!(
            reasons[2],
            (
                "flackiness".to_owned(),
                "word".to_owned(),
                "Spelling.".to_owned()
            )
        );
    }

    #[test]
    fn a_removed_word_in_a_joined_change_has_its_own_reason() {
        let reasons_of = |why: &str, zh: &str| {
            let fix = json!({
                "id": 1,
                "text": "Send me the file first, and call after I reply.",
                "kind": "punctuation",
                "why": "Two fixes.",
                "changes": [
                    { "old": "at first , call", "new": "first, and call", "kind": "punctuation", "why": why, "zh": zh },
                    { "old": "reply", "new": "reply.", "kind": "punctuation", "why": "Add a period.", "zh": "加句号。" },
                ],
            });
            reasons("Send me the file at first , call after I reply", fix)
        };
        let row =
            |old: &str, kind: &str, why: &str| (old.to_owned(), kind.to_owned(), why.to_owned());

        let joined = "Remove \"at\" and join the commands with \"and\".";
        let zh = "两个祈使句要用 and 连接。";
        assert_eq!(
            reasons_of(joined, zh),
            [
                row("at ", "redundancy", &format!("{joined}\n这里不需要 at。")),
                row("call", "punctuation", &format!("{joined}\n{zh}")),
                row("reply", "punctuation", "Add a period.\n加句号。"),
            ]
        );
        assert_eq!(
            reasons_of("Join the commands with \"and\".", "不要 at，再加 and。")[0].2,
            "\"at\" is not needed here.\n不要 at，再加 and。"
        );

        // "the" is in the reason and in the rest of the change, but it is not what they explain.
        let fix = json!({
            "id": 1,
            "text": "Send me the file at first, and call after I reply.",
            "kind": "punctuation",
            "why": "Join the commands.",
            "changes": [
                { "old": "the file at the first , call", "new": "the file at first, and call", "kind": "punctuation", "why": "Use \"and\" to join the two commands.", "zh": zh },
                { "old": "reply", "new": "reply.", "kind": "punctuation", "why": "Add a period.", "zh": "加句号。" },
            ],
        });
        assert_eq!(
            reasons("Send me the file at the first , call after I reply", fix)[0],
            row(
                "the ",
                "redundancy",
                "\"the\" is not needed here.\n这里不需要 the。"
            )
        );

        // A word that moves keeps its reason, also when its comma does not move along.
        let fix = json!({
            "id": 1,
            "text": "I went home yesterday and called him.",
            "kind": "grammar",
            "why": "Two fixes.",
            "changes": [
                { "old": "Yesterday, I went home", "new": "I went home yesterday", "kind": "clarity", "why": "Put the time at the end.", "zh": "时间放在句尾。" },
                { "old": "call", "new": "called", "kind": "grammar", "why": "Use the past.", "zh": "用过去式。" },
            ],
        });
        assert_eq!(
            reasons("Yesterday, I went home and call him.", fix)[0].2,
            "Put the time at the end.\n时间放在句尾。"
        );
    }

    /// Evaluates `fixed` with one change per pair of `changes`.
    fn check(original: &str, fixed: &str, changes: &[(&str, &str)], ratio: f64) -> Outcome {
        let changes: Vec<Value> = changes
            .iter()
            .map(|(old, new)| json!({ "old": old, "new": new, "why": "A reason." }))
            .collect();
        let fix = json!({ "id": 1, "text": fixed, "why": "A reason.", "changes": changes });
        let fix = serde_json::from_value(fix).unwrap();
        evaluate(original, &mask(original), &fix, ratio)
    }

    #[test]
    fn fixes_next_to_a_line_break_keep_it() {
        for (original, fixed, changes, expected) in [
            ("We was\nlate.", "We were late.", vec![], "We were\nlate."),
            ("We\nwas late.", "We were late.", vec![], "We\nwere late."),
            (
                "😀 We\nwas\nlate.",
                "😀 We were late.",
                vec![],
                "😀 We\nwere\nlate.",
            ),
            (
                "We was\u{2028}late.",
                "We were late.",
                vec![],
                "We were\u{2028}late.",
            ),
            ("I need\nbook.", "I need a book.", vec![], "I need\na book."),
            (
                "However\nI agree.",
                "However, I agree.",
                vec![],
                "However,\nI agree.",
            ),
            ("It is\nis fine.", "It is fine.", vec![], "It is\nfine."),
            (
                "I has\nwent home.",
                "I have gone home.",
                vec![("has", "have"), ("went", "gone")],
                "I have\ngone home.",
            ),
            (
                "She have\ntwo cat and\nthree dog.",
                "She has two cats and three dogs.",
                vec![("have", "has"), ("cat", "cats"), ("dog", "dogs")],
                "She has\ntwo cats and\nthree dogs.",
            ),
        ] {
            let outcome = check(original, fixed, &changes, 1.0);
            assert!(
                matches!(outcome, Outcome::Fixed(_)),
                "{original:?}: {outcome:?}"
            );
            assert_eq!(apply(original, &outcome), expected);
        }
        assert_eq!(
            check("We were\nlate.", "We were late.", &[], 1.0),
            Outcome::Echo
        );
    }

    #[test]
    fn a_fix_that_cannot_keep_a_line_break_rejects_the_sentence() {
        let moved = [("Yesterday we met the team", "We met the team yesterday")];
        for (original, fixed, changes) in [
            // Only "team" -> "team yesterday" would repeat the word.
            (
                "Yesterday\nwe met the team.",
                "We met the team yesterday.",
                &moved[..],
            ),
            ("We met in\norder to talk.", "We met to talk.", &[]),
            ("Well\nwe agree.", "we agree.", &[]),
            ("We agree\nnow.", "We agree.", &[]),
            ("The big\nred car.", "The red car.", &[]),
            ("We was\r\nlate.", "We were late.", &[]),
            // One reason for both words, so they are one fix.
            (
                "I has\nwent home.",
                "I have gone home.",
                &[("has went", "have gone")],
            ),
            (
                "We saw a lot\nof big dog.",
                "We saw many big dogs.",
                &[("a lot of", "many"), ("dog", "dogs")],
            ),
        ] {
            assert_eq!(
                check(original, fixed, changes, 1.0),
                Outcome::Rejected(Rejection::LineBreak),
                "{original:?}"
            );
        }
        // The edit ratio still counts the words around the break.
        assert_eq!(
            check(
                "Yesterday\nwe met the team.",
                "We met the team yesterday.",
                &moved,
                0.35
            ),
            Outcome::Rejected(Rejection::EditRatio)
        );
    }

    #[test]
    fn edits_of_chinese_are_dropped_and_the_others_stay() {
        let has = ("has", "have");
        for (original, fixed, changes, expected) in [
            (
                "They has a 很大的 garden.",
                "They have a very big garden.",
                vec![has, ("很大的", "very big")],
                "They have a 很大的 garden.",
            ),
            (
                "I bought 苹果 and book in 上海.",
                "I bought apples and a book in Shanghai.",
                vec![("苹果", "apples"), ("book", "a book"), ("上海", "Shanghai")],
                "I bought 苹果 and a book in 上海.",
            ),
            (
                "They has a\n很大的 garden",
                "They have a very big garden.",
                vec![has, ("很大的", "very big")],
                "They have a\n很大的 garden",
            ),
            // Only the spaces beside the Chinese change.
            (
                "They has a 很大的 garden.",
                "They have a很大的garden.",
                vec![has],
                "They have a 很大的 garden.",
            ),
            (
                "They has a很大的garden.",
                "They have a 很大的 garden.",
                vec![has],
                "They have a很大的garden.",
            ),
            (
                "我们have two dog在家.",
                "我们 have two dogs 在家.",
                vec![("dog", "dogs")],
                "我们have two dogs在家.",
            ),
            (
                "I has 一个 dog.",
                "I have一个dog.",
                vec![has],
                "I have 一个 dog.",
            ),
            (
                "在家 we was happy.",
                "在家we were happy.",
                vec![("was", "were")],
                "在家 we were happy.",
            ),
            (
                "They has 一个 dog in 上海.",
                "They have一个 dog in Shanghai.",
                vec![has, ("上海", "Shanghai")],
                "They have 一个 dog in 上海.",
            ),
            (
                "We 去 the 北京 today.",
                "We 去北京 today.",
                vec![("the", "")],
                "We 去 北京 today.",
            ),
            (
                "They has a 很大的 漂亮的 garden.",
                "They have a 很大的漂亮的 garden.",
                vec![has, ("很大的 漂亮的", "很大的漂亮的")],
                "They have a 很大的 漂亮的 garden.",
            ),
            (
                "We养cat, and I cook 在家.",
                "We 养 a cat, and I cook dinner 在家.",
                vec![("cat", "a cat"), ("cook", "cook dinner")],
                "We养a cat, and I cook dinner 在家.",
            ),
            (
                "I cook 在家, 在家 we was happy.",
                "I cook dinner在家, 在家today we were happy.",
                vec![("cook", "cook dinner"), ("we", "today we"), ("was", "were")],
                "I cook dinner 在家, 在家 today we were happy.",
            ),
            (
                "I has  一个 dog.",
                "I have 一个 dog.",
                vec![has],
                "I have  一个 dog.",
            ),
            (
                "I has\r\n一个 dog.",
                "I have 一个 dog.",
                vec![has],
                "I have\r\n一个 dog.",
            ),
            // Punctuation between Chinese words.
            (
                "I likes 苹果 香蕉.",
                "I like 苹果,香蕉.",
                vec![("likes", "like"), ("苹果 香蕉", "苹果,香蕉")],
                "I like 苹果, 香蕉.",
            ),
            (
                "I stay, 在家 today.",
                "I stay在家 today.",
                vec![("stay, 在家", "stay 在家")],
                "I stay 在家 today.",
            ),
            (
                "I was late 因为 he was sick.",
                "I was late,因为 he was sick.",
                vec![("late", "late,")],
                "I was late, 因为 he was sick.",
            ),
            (
                "I stay 在家 we was happy.",
                "I stay 在家,we were happy.",
                vec![("在家", "在家,"), ("was", "were")],
                "I stay 在家, we were happy.",
            ),
            (
                "When I stay 在家, we was happy.",
                "When I stay 在家we were happy.",
                vec![("在家, we", "在家 we"), ("was", "were")],
                "When I stay 在家 we were happy.",
            ),
            // Kangxi radicals, which are not letters.
            (
                "They has ⽤⽤⽤a dog.",
                "They have ⽤⽤⽤ a dog.",
                vec![has],
                "They have ⽤⽤⽤a dog.",
            ),
            // A word added or deleted at one end of the sentence.
            (
                "公司 is big.",
                "The 公司 is big.",
                vec![("公司", "The 公司")],
                "The 公司 is big.",
            ),
            (
                "I will stay 在家",
                "I will stay 在家 today",
                vec![("在家", "在家 today")],
                "I will stay 在家 today",
            ),
            (
                "However, 在家 we was happy.",
                "在家 we were happy.",
                vec![("However, 在家", "在家"), ("was", "were")],
                "在家 we were happy.",
            ),
            (
                "I stays 在家 now",
                "I stay 在家",
                vec![("stays", "stay"), ("在家 now", "在家")],
                "I stay 在家",
            ),
            (
                "They calls it 在家 now.",
                "They call it (在家) now.",
                vec![("calls", "call"), ("在家", "(在家)")],
                "They call it (在家) now.",
            ),
            // English directly beside Chinese.
            (
                "我们have two dog在家.",
                "我们have two dogs在家.",
                vec![("dog", "dogs")],
                "我们have two dogs在家.",
            ),
        ] {
            let outcome = check(original, fixed, &changes, 1.0);
            assert!(
                matches!(outcome, Outcome::Fixed(_)),
                "{original:?}: {outcome:?}"
            );
            assert_eq!(apply(original, &outcome), expected);
        }
    }

    #[test]
    fn edits_that_may_need_the_chinese_edit_reject_the_sentence() {
        for (original, fixed, changes) in [
            // Nothing else is left.
            (
                "They have a 很大的 garden.",
                "They have a very big garden.",
                vec![("很大的", "very big")],
            ),
            // The translation moved, alone or together with another fix.
            (
                "We met yesterday 在公司.",
                "We met at work yesterday.",
                vec![("met yesterday", "met at work yesterday")],
            ),
            (
                "We meet yesterday 在公司.",
                "We met at work yesterday.",
                vec![("meet", "met at work"), ("在公司", "")],
            ),
            (
                "详细的 report is good.",
                "The good report is detailed.",
                vec![("详细的", "The good"), ("good", "detailed")],
            ),
            // The article belongs to the translation.
            (
                "I ate a \"苹果\" today.",
                "I ate an \"apple\" today.",
                vec![("a", "an"), ("苹果", "apple")],
            ),
        ] {
            assert_eq!(
                check(original, fixed, &changes, 1.0),
                Outcome::Rejected(Rejection::Chinese),
                "{original:?}"
            );
        }
        // One reason for both edits, or only a reason for the sentence.
        for changes in [vec![("has a 很大的", "have a very big")], vec![]] {
            assert_eq!(
                check(
                    "They has a 很大的 garden.",
                    "They have a very big garden.",
                    &changes,
                    1.0
                ),
                Outcome::Rejected(Rejection::MissingReason)
            );
        }
    }

    #[test]
    fn a_reason_about_dropped_spaces_explains_nothing_else() {
        for (original, fixed, change) in [
            (
                "They has a很大的garden.",
                "They have a 很大的 garden.",
                ("a很大的garden", "a 很大的 garden"),
            ),
            (
                "We see a很大的dog and cat.",
                "We see a 很大的 dog and a cat.",
                ("a很大的dog", "a 很大的 dog"),
            ),
        ] {
            assert_eq!(
                check(original, fixed, &[change], 1.0),
                Outcome::Rejected(Rejection::MissingReason),
                "{original:?}"
            );
        }
    }

    #[test]
    fn an_added_final_period_does_not_reject_explained_fixes() {
        let has = ("has", "have");
        for (original, fixed, changes, expected) in [
            (
                "They has seen the house",
                "They have seen the house.",
                vec![has],
                "They have seen the house",
            ),
            (
                "They has two dog",
                "They have two dogs.",
                vec![has, ("dog", "dogs")],
                "They have two dogs",
            ),
            (
                "They has read `a.md`",
                "They have read ⟦0⟧.",
                vec![has],
                "They have read `a.md`",
            ),
            // With a reason, the period stays.
            (
                "They has seen the house",
                "They have seen the house.",
                vec![has, ("house", "house.")],
                "They have seen the house.",
            ),
        ] {
            let outcome = check(original, fixed, &changes, 1.0);
            assert_eq!(apply(original, &outcome), expected, "{outcome:?}");
        }

        for (original, fixed, changes) in [
            // The other change has no reason of its own.
            ("They has left", "They have left.", vec![]),
            ("They has two dog", "They have two dogs.", vec![has]),
            // The period replaces other punctuation.
            ("They has left?", "They have left.", vec![has]),
        ] {
            assert_eq!(
                check(original, fixed, &changes, 1.0),
                Outcome::Rejected(Rejection::MissingReason),
                "{original:?}"
            );
        }
        assert_eq!(
            check(
                "They\nhas\ngone",
                "They gone.",
                &[("They has", "They")],
                1.0
            ),
            Outcome::Rejected(Rejection::LineBreak)
        );
    }

    #[test]
    fn punctuation_and_the_next_word_can_have_their_own_reasons() {
        let original = "They has seen the house, its a nice place";
        let fixed = "They have seen the house; it's a nice place.";
        let comma = ("house,", "house;");
        let word = ("its", "it's");

        for changes in [
            vec![("has", "have"), comma, word],
            vec![("has", "have"), comma, ("its a", "it's a")],
        ] {
            let outcome = check(original, fixed, &changes, 1.0);
            assert_eq!(
                apply(original, &outcome),
                "They have seen the house; it's a nice place"
            );
            let Outcome::Fixed(fixes) = outcome else {
                unreachable!()
            };
            assert_eq!(fixes.len(), 3);
        }

        // One change for both stays one fix.
        let both = [("has", "have"), ("house, its", "house; it's")];
        let Outcome::Fixed(fixes) = check(original, fixed, &both, 1.0) else {
            panic!("not fixed");
        };
        assert_eq!(fixes.len(), 2);

        // Without a reason for one part, the only fix keeps the reason of the sentence.
        let good = "A contraction.";
        for (comma_why, word_why) in [("", good), ("No changes needed.", good), (good, "")] {
            let sentence = "I like the house, its nice.";
            let fix = json!({
                "id": 1,
                "text": "I like the house; it's nice.",
                "why": "Two clauses.",
                "changes": [
                    { "old": "house,", "new": "house;", "why": comma_why },
                    { "old": "its", "new": "it's", "why": word_why },
                ],
            });
            let expected = (", its".to_owned(), String::new(), "Two clauses.".to_owned());
            assert_eq!(reasons(sentence, fix), [expected]);
        }

        for changes in [[("has", "have"), comma], [("has", "have"), word]] {
            assert_eq!(
                check(original, fixed, &changes, 1.0),
                Outcome::Rejected(Rejection::MissingReason)
            );
        }
    }

    #[test]
    fn an_added_comma_and_the_next_word_can_have_their_own_reasons() {
        let reason = |old: &str, new: &str| json!({ "old": old, "new": new, "why": new });
        for (sentence, text, changes, expected) in [
            (
                "In the end its a nice place.",
                "In the end, it's a nice place.",
                vec![reason("end", "end,"), reason("its", "it's")],
                vec![("end", "end,"), ("its", "it's")],
            ),
            (
                "In the end\nits a nice place.",
                "In the end, it's a nice place.",
                vec![reason("end its", "end, its"), reason("its", "it's")],
                vec![("end", "end, its"), ("its", "it's")],
            ),
            // Each comma keeps its own reason.
            (
                "Yes we agree but in the end its a nice place.",
                "Yes, we agree but in the end, it's a nice place.",
                vec![
                    reason("Yes", "Yes,"),
                    reason("end", "end,"),
                    reason("its", "it's"),
                ],
                vec![("Yes", "Yes,"), ("end", "end,"), ("its", "it's")],
            ),
        ] {
            let fix = json!({ "id": 1, "text": text, "changes": changes });
            let found = reasons(sentence, fix);
            let found: Vec<_> = found
                .iter()
                .map(|(old, _, why)| (old.as_str(), why.as_str()))
                .collect();
            assert_eq!(found, expected);
        }

        // An addition on its own still takes the reason of the most specific change.
        for (sentence, text, changes, expected) in [
            (
                "Yes we agree.",
                "Yes, we agree.",
                json!([
                    { "old": "Yes", "new": "Yes,", "why": "" },
                    { "old": "", "new": ",", "why": "An introductory word." },
                ]),
                "An introductory word.",
            ),
            (
                "I need book.",
                "I need a book.",
                json!([
                    { "old": "need", "new": "need a", "why": "One book." },
                    { "old": "I need book.", "new": "I need a book.", "why": "Better." },
                ]),
                "One book.",
            ),
        ] {
            let fix = json!({ "id": 1, "text": text, "changes": changes });
            assert_eq!(reasons(sentence, fix)[0].2, expected);
        }

        let sentence = "Yes we agree but in the end its a nice place.";
        let text = "Yes, we agree but in the end, it's a nice place.";
        for changes in [
            // The reason of the first comma does not explain the second one.
            vec![("Yes", "Yes,"), ("its", "it's")],
            vec![("Yes", "Yes,"), ("end", "end,")],
            vec![("Yes", "Yes,"), ("", ","), ("its", "it's")],
        ] {
            assert_eq!(
                check(sentence, text, &changes, 1.0),
                Outcome::Rejected(Rejection::MissingReason)
            );
        }
    }

    #[test]
    fn an_addition_never_shows_the_reason_of_another_place() {
        let missing_comma = "A comma (逗号) is missing here.\n这里缺一个逗号。";
        let missing_a = "\"a\" is missing here.\n这里缺少 a。";
        for (sentence, text, changes, expected) in [
            (
                "In the end its nice but yes we agree.",
                "In the end, it's nice but yes, we agree.",
                vec![("end", "end,"), ("its", "it's"), ("yes", "yes,")],
                vec!["end,", "it's", "yes,"],
            ),
            // Nothing explains the second comma.
            (
                "In the end its nice but yes we agree.",
                "In the end, it's nice but yes, we agree.",
                vec![("end", "end,"), ("its", "it's")],
                vec!["end,", "it's", missing_comma],
            ),
            // The comma in the first change is not new.
            (
                "Well, he go home and yes we agree.",
                "Well, he goes home and yes, we agree.",
                vec![("Well, he go", "Well, he goes")],
                vec!["Well, he goes", missing_comma],
            ),
            (
                "He has cat and she has dog.",
                "He has a cat and she has a dog.",
                vec![("dog", "a dog")],
                vec![missing_a, "a dog"],
            ),
            // The model does not say which place it means.
            (
                "Yes we agree but no they left.",
                "Yes, we agree but no, they left.",
                vec![("", ",")],
                vec![missing_comma, missing_comma],
            ),
            (
                "Yes we agrees.",
                "Yes, we agree.",
                vec![("", ","), ("agrees", "agree")],
                vec![",", "agree"],
            ),
            // The changes next to the comma do not add it there.
            (
                "However yes we agree.",
                "However, yes, we agree.",
                vec![("However yes", "However, yes"), ("yes", "yes,")],
                vec!["However, yes", "yes,"],
            ),
            (
                "However yes we agree.",
                "However, yes, we agree.",
                vec![("yes", "yes,")],
                vec![missing_comma, "yes,"],
            ),
            (
                "Well, he say yes we agree.",
                "Well, he says yes, we agree.",
                vec![("Well, he say yes", "Well, he says yes")],
                vec!["Well, he says yes", missing_comma],
            ),
            // Repeated words.
            (
                "Yes we agree but yes they left.",
                "Yes, we agree but yes, they left.",
                vec![("Yes", "Yes,"), ("yes", "yes,")],
                vec!["Yes,", "yes,"],
            ),
            (
                "So yes we agree but yes they left.",
                "So yes, we agree but yes, they left.",
                vec![("yes", "yes,")],
                vec![missing_comma, missing_comma],
            ),
            // One change can explain two additions.
            (
                "My friend who is tall left and he go home.",
                "My friend, who is tall, left and he goes home.",
                vec![
                    ("friend who is tall", "friend, who is tall,"),
                    ("go", "goes"),
                ],
                vec!["friend, who is tall,", "friend, who is tall,", "goes"],
            ),
        ] {
            let changes: Vec<_> = changes
                .iter()
                .map(|(old, new)| json!({ "old": old, "new": new, "why": new }))
                .collect();
            let fix = json!({ "id": 1, "text": text, "changes": changes });
            let whys: Vec<_> = reasons(sentence, fix)
                .into_iter()
                .map(|(_, _, why)| why)
                .collect();
            assert_eq!(whys, expected, "{sentence}");
        }
    }

    #[test]
    fn joined_fixes_keep_the_reasons_of_their_places() {
        for kind in ["grammar", "word"] {
            let fixes = |sentence: &str, text: &str, changes: &[(&str, &str)]| {
                let changes: Vec<_> = changes
                    .iter()
                    .map(|(old, new)| json!({ "old": old, "new": new, "kind": kind, "why": new }))
                    .collect();
                let fix = json!({ "id": 1, "text": text, "changes": changes });
                let fix = serde_json::from_value(fix).unwrap();
                match evaluate(sentence, &mask(sentence), &fix, 1.0) {
                    Outcome::Fixed(fixes) => fixes,
                    outcome => panic!("{outcome:?}"),
                }
            };
            let original = "We need a apple and a hour and he see a owl.";
            let corrected = "We need an apple and an hour and he see a owl.";
            let first = fixes(
                original,
                corrected,
                &[("a apple", "an apple"), ("a hour", "an hour")],
            );
            let second = fixes(
                corrected,
                "We need an apple and an hour and he sees an owl.",
                &[("see", "sees"), ("a owl", "an owl")],
            );

            let joined = combine(original, &first, &second, 1.0).unwrap();
            let Outcome::Fixed(joined) = joined else {
                panic!("{joined:?}")
            };
            let whys: Vec<_> = joined.iter().map(|fix| fix.why.as_str()).collect();
            assert_eq!(whys, ["an apple", "an hour", "sees", "an owl"]);
        }
    }

    #[test]
    fn a_replacement_never_shows_the_reason_of_another_place() {
        let an = "\"a\" should be \"an\" here.\n这里应把 a 改成 an。";
        let not_the = "\"the\" is not needed here.\n这里不需要 the。";
        for (kind, sentence, text, changes, expected) in [
            (
                "grammar",
                "We need a apple and a hour.",
                "We need an apple and an hour.",
                vec![("a apple", "an apple"), ("a hour", "an hour")],
                vec!["an apple", "an hour"],
            ),
            (
                "grammar",
                "We need a apple and a hour.",
                "We need an apple and an hour.",
                vec![("a hour", "an hour")],
                vec![an, "an hour"],
            ),
            // The model does not say which place it means.
            (
                "grammar",
                "We need a apple and a hour.",
                "We need an apple and an hour.",
                vec![("a", "an")],
                vec![an, an],
            ),
            // These reasons are about the word itself.
            (
                "word",
                "They recieve what we recieve.",
                "They receive what we receive.",
                vec![("recieve", "receive")],
                vec!["receive", "receive"],
            ),
            (
                "grammar",
                "Now i think i know.",
                "Now I think I know.",
                vec![("i", "I")],
                vec!["I", "I"],
            ),
            // Two changes next to each other, each with its own reason.
            (
                "grammar",
                "He say its nice, its cheap and its big.",
                "He says its nice; it's cheap and it's big.",
                vec![
                    ("say", "says"),
                    ("its big", "it's big"),
                    ("nice, its", "nice; its"),
                    ("its cheap", "it's cheap"),
                ],
                vec!["says", "nice; its", "it's cheap", "it's big"],
            ),
            (
                "grammar",
                "We like the nature and the music.",
                "We like nature and music.",
                vec![("the music", "music")],
                vec![not_the, "music"],
            ),
            // The quote is not exact, and the change does not make the first edit.
            (
                "grammar",
                "We like the nature and the cats is here.",
                "We like nature and the cats are here.",
                vec![("The cats is", "The cats are")],
                vec![not_the, "The cats are"],
            ),
            (
                "grammar",
                "We like the nature and saw the cat.",
                "We like nature and saw a cat.",
                vec![("The cat", "A cat")],
                vec![
                    not_the,
                    "\"the\" should be \"a\" here.\n这里应把 the 改成 a。",
                ],
            ),
            (
                "grammar",
                "We need a apple and a egg.",
                "We need an apple and some eggs.",
                vec![("A egg", "An eggs"), ("a egg", "some eggs")],
                vec![an, "some eggs"],
            ),
            // The quote is not exact, but only one edit fits.
            (
                "grammar",
                "We was late and he go home.",
                "We were late and he goes home.",
                vec![("we was", "we were"), ("he go", "he goes")],
                vec!["we were", "he goes"],
            ),
        ] {
            let changes: Vec<_> = changes
                .iter()
                .map(|(old, new)| json!({ "old": old, "new": new, "kind": kind, "why": new }))
                .collect();
            let fix = json!({ "id": 1, "text": text, "changes": changes });
            let whys: Vec<_> = reasons(sentence, fix)
                .into_iter()
                .map(|(_, _, why)| why)
                .collect();
            assert_eq!(whys, expected, "{sentence}");
        }
    }

    #[test]
    fn joined_fixes_do_not_cross_a_line_break() {
        let original = "I has\nwent home.";
        let fixes = |sentence: &str, fixed: &str| match check(sentence, fixed, &[], 1.0) {
            Outcome::Fixed(fixes) => fixes,
            outcome => panic!("{outcome:?}"),
        };
        let first = fixes(original, "I have went home.");
        let mut second = fixes("I have\nwent home.", "I have gone home.");

        let joined = combine(original, &first, &second, 1.0).unwrap();
        assert_eq!(apply(original, &joined), "I have\ngone home.");
        let Outcome::Fixed(joined) = joined else {
            unreachable!()
        };
        assert_eq!(joined.len(), 2);

        // Without a line break in either fix, but with one between them that cannot be split.
        second[0].replacement = "been gone".to_owned();
        assert_eq!(combine(original, &first, &second, 1.0), None);
    }

    #[test]
    fn keeps_chinese_in_reasons_whole() {
        let sentence = "We was late, so the bus leaved without us.";
        let first = r#"Use "were" with "we" (第一人称复数)."#;
        let second = r#"The past of "leave" is irregular (不规则动词)."#;
        let fix = json!({"id": 1, "text": "We were late, so the bus left without us.", "changes": [
            {"old": "was", "new": "were", "why": first},
            {"old": "leaved", "new": "left", "why": second},
        ]});

        let whys: Vec<_> = reasons(sentence, fix)
            .into_iter()
            .map(|(_, _, why)| why)
            .collect();

        assert_eq!(whys, [first, second]);
    }

    #[test]
    fn rejects_multiple_edits_with_only_a_sentence_reason() {
        let original = "She go home and teh cat sleeps.";
        let fix = serde_json::from_value(
            json!({"id":1,"text":"She goes home and the cat sleeps.","why":"Agreement."}),
        )
        .unwrap();
        assert_eq!(
            evaluate(original, &mask(original), &fix, 1.0),
            Outcome::Rejected(Rejection::MissingReason)
        );
    }
    #[test]
    fn a_change_matches_whole_words_only() {
        let change = |old: &str, new: &str| Change {
            old: old.to_owned(),
            new: new.to_owned(),
            kind: String::new(),
            why: format!("{old} -> {new}"),
        };
        let changes = [
            change("flackiness", "flakiness"),
            change("need book", "need a book"),
        ];

        // "a" is inside "flackiness", but not a word of it.
        assert_eq!(change_of("book", "a book", &changes), Some(&changes[1]));
        assert_eq!(change_of("a", "", &changes), None);
        assert_eq!(
            change_of("Flackiness", "flakiness", &changes),
            Some(&changes[0])
        );
        // An exact match wins over a longer change that also contains the hunk.
        let changes = [
            change("we was ready", "we were ready"),
            change("was", "were"),
        ];
        assert_eq!(change_of("was", "were", &changes), Some(&changes[1]));
    }
    #[test]
    fn interpret_maps_fixes_to_sentences() {
        let config = LlmConfig::default();
        let prepared = prepare(
            &config,
            Dialect::American,
            vec![
                "The site are down, see `status.md`.".to_owned(),
                "This one is fine.".to_owned(),
                "Yesterday we go to the office.".to_owned(),
            ],
            None,
        );
        let body = completion(json!([
            { "id": 3, "text": "Yesterday we went to the office.", "kind": "grammar", "changes": [{"old":"go","new":"went","why":"Past tense."}] },
            { "id": 1, "text": "The site is down, see ⟦0⟧.", "kind": "grammar", "why": "Agreement." },
            { "id": 1, "text": "Ignored second fix.", "kind": "grammar", "why": "" },
            { "id": 9, "text": "Unknown id.", "kind": "grammar", "why": "" },
        ]));

        let outcomes = interpret(&prepared, &config, &body).unwrap();

        assert_eq!(
            apply(&prepared.sentences[0], &outcomes[0]),
            "The site is down, see `status.md`."
        );
        assert_eq!(outcomes[1], Outcome::Correct);
        assert_eq!(
            apply(&prepared.sentences[2], &outcomes[2]),
            "Yesterday we went to the office."
        );
        assert_eq!(
            outcomes[2],
            Outcome::Fixed(vec![SentenceFix {
                start: 13,
                end: 15,
                replacement: "went".to_owned(),
                kind: "grammar".to_owned(),
                why: "Past tense.".to_owned(),
            }])
        );
    }

    #[test]
    fn preserves_adjacent_learner_corrections_with_individual_reasons() {
        let text = "I has a apple and i recieve it yesterday.";
        let config = LlmConfig::default();
        let request = prepare(&config, Dialect::American, vec![text.into()], None);
        let reply = completion(json!([{
            "id":1, "text":"I had an apple and I received it yesterday.",
            "changes":[
                {"old":"has","new":"had","why":"Past tense."},
                {"old":"a","new":"an","why":"Vowel sound."},
                {"old":"i","new":"I","why":"Capitalize the pronoun."},
                {"old":"recieve","new":"received","why":"Spelling and tense."}
            ]
        }]));
        let results = interpret(&request, &config, &reply).unwrap();
        let Outcome::Fixed(fixes) = &results[0] else {
            panic!("{results:?}")
        };
        assert_eq!(
            apply_fixes(text, fixes),
            "I had an apple and I received it yesterday."
        );
        assert_eq!(
            fixes.iter().map(|f| f.why.as_str()).collect::<Vec<_>>(),
            [
                "Past tense.",
                "Vowel sound.",
                "Capitalize the pronoun.",
                "Spelling and tense."
            ]
        );
        let strict = LlmConfig {
            max_edit_ratio: 0.35,
            ..config
        };
        assert_eq!(
            interpret(&request, &strict, &reply).unwrap(),
            [Outcome::Rejected(Rejection::EditRatio)]
        );
    }

    #[test]
    fn damaged_placeholders_are_rejected() {
        let config = LlmConfig::default();
        let prepared = prepare(
            &config,
            Dialect::American,
            vec!["See https://x.dev now, it are good.".to_owned()],
            None,
        );
        let body = completion(
            json!([{ "id": 1, "text": "See the site now, it is good.", "kind": "grammar", "why": "" }]),
        );

        assert_eq!(
            interpret(&prepared, &config, &body).unwrap(),
            vec![Outcome::Rejected(Rejection::Placeholders)]
        );
    }

    #[test]
    fn echo_and_no_error_reasons() {
        let config = LlmConfig::default();
        let prepared = prepare(
            &config,
            Dialect::American,
            vec!["It is fine.".to_owned(), "It was good enough.".to_owned()],
            None,
        );
        let body = completion(json!([
            { "id": 1, "text": "It is  fine.", "kind": "grammar", "why": "Fixed." },
            { "id": 2, "text": "It was quite good.", "kind": "clarity", "why": "No changes needed." },
        ]));

        assert_eq!(
            interpret(&prepared, &config, &body).unwrap(),
            vec![Outcome::Echo, Outcome::Rejected(Rejection::SaysNoError)]
        );
    }

    #[test]
    fn fixes_never_edit_protected_text() {
        let evaluated = |original: &str, fixed: &str| {
            let masked = mask(original);
            let fix = Fix {
                id: 1,
                text: fixed.into(),
                changes: vec![Change {
                    old: original.into(),
                    new: fixed.into(),
                    kind: "grammar".into(),
                    why: "Reason.".into(),
                }],
                kind: "grammar".into(),
                why: "Reason.".into(),
            };
            evaluate(original, &masked, &fix, 1.0)
        };

        assert_eq!(
            evaluated("we `we` we go.", "we we ⟦0⟧ go."),
            Outcome::Rejected(Rejection::Placeholders)
        );
        for (original, fixed, expected) in [
            (
                "He go to www.example.org/go <pre>go</pre> now.",
                "He goes to ⟦0⟧ ⟦1⟧ now.",
                "He goes to www.example.org/go <pre>go</pre> now.",
            ),
            (
                "example.org site is down today.",
                "The ⟦0⟧ site is down today.",
                "The example.org site is down today.",
            ),
        ] {
            let Outcome::Fixed(fixes) = evaluated(original, fixed) else {
                panic!("{original}");
            };
            assert_eq!(apply_fixes(original, &fixes), expected);
        }
    }

    #[test]
    fn an_addition_beside_punctuation_is_kept() {
        for (original, fixed, change, shown) in [
            // Without and with another change at the end of the sentence.
            (
                "Send it at first , call me later.",
                "Send it first, and call me later.",
                ("at first , call", "first, and call"),
                "Send it first , and call me later.",
            ),
            (
                "Send it at first , call me later",
                "Send it first, and call me later.",
                ("at first , call", "first, and call"),
                "Send it first , and call me later.",
            ),
            (
                "Send it first , call me later.",
                "Send it first, and call me later.",
                ("first , call", "first, and call"),
                "Send it first , and call me later.",
            ),
            (
                "Send it first , call me later.",
                "Send it first, and then call me later.",
                ("first , call", "first, and then call"),
                "Send it first , and then call me later.",
            ),
            (
                "Send it first ; call me later.",
                "Send it first; then call me later.",
                ("first ; call", "first; then call"),
                "Send it first ; then call me later.",
            ),
            (
                "Send it (first ) call me later.",
                "Send it (first) and call me later.",
                ("first ) call", "first) and call"),
                "Send it (first ) and call me later.",
            ),
            (
                "Send it first,call me later.",
                "Send it first, and call me later.",
                ("first,call", "first, and call"),
                "Send it first, and call me later.",
            ),
            (
                "Send it first , call me later .",
                "Send it first, and call me later.",
                ("first , call", "first, and call"),
                "Send it first , and call me later .",
            ),
            (
                "Send it first , 我 call later.",
                "Send it first, and 我 call later.",
                ("first , 我", "first, and 我"),
                "Send it first , and 我 call later.",
            ),
            (
                "Send it first , \"call\" me later.",
                "Send it first, and \"call\" me later.",
                ("first , \"call\"", "first, and \"call\""),
                "Send it first , and \"call\" me later.",
            ),
            // More than one space: the model gets one, and the others stay.
            (
                "Send it first,  call me later.",
                "Send it first, and call me later.",
                ("first, call", "first, and call"),
                "Send it first,  and call me later.",
            ),
            (
                "Send it at first ,  call me later",
                "Send it first, and call me later.",
                ("at first , call", "first, and call"),
                "Send it first ,  and call me later.",
            ),
            (
                "Send it first,\r\ncall me later.",
                "Send it first, and call me later.",
                ("first, call", "first, and call"),
                "Send it first,\r\nand call me later.",
            ),
            // Without a removed space.
            (
                "Send it first, \"call\" me later.",
                "Send it first, and \"call\" me later.",
                ("first, \"call\"", "first, and \"call\""),
                "Send it first, and \"call\" me later.",
            ),
            (
                "After that (or before) call me later.",
                "After that (or before), call me later.",
                ("before) call", "before), call"),
                "After that (or before), call me later.",
            ),
        ] {
            let outcome = check(original, fixed, &[change, ("later", "later.")], 1.0);
            assert_eq!(apply(original, &outcome), shown);
        }
    }

    #[test]
    fn an_addition_and_a_replacement_after_two_spaces_stay_together() {
        let outcome = |space: &str| {
            check(
                &format!("Send it first,{space}call me later."),
                "Send it first, and phone me later.",
                &[("first, call", "first, and call"), ("call", "phone")],
                1.0,
            )
        };
        assert_eq!(
            apply("Send it first,  call me later.", &outcome("  ")),
            "Send it first, and phone me later."
        );
        assert_eq!(outcome("\r\n"), Outcome::Rejected(Rejection::LineBreak));
    }

    #[test]
    fn an_addition_before_a_single_quote_does_not_overlap_the_next_fix() {
        for (original, fixed, change, shown) in [
            (
                "Send it first,  'call' me later.",
                "Send it first, and 'phone' me later.",
                ("first, 'call'", "first, and 'phone'"),
                "Send it first,  and 'phone' me later.",
            ),
            (
                "Send it first, 'call' me later.",
                "Send it first, and 'phone' me later.",
                ("first, 'call'", "first, and 'phone'"),
                "Send it first, and 'phone' me later.",
            ),
            (
                "Send it first,  dogs' bark later.",
                "Send it first, and dogs bark later.",
                ("first, dogs' bark", "first, and dogs bark"),
                "Send it first,  and dogs bark later.",
            ),
        ] {
            let outcome = check(original, fixed, &[change], 1.0);
            let Outcome::Fixed(fixes) = &outcome else {
                panic!("{outcome:?}");
            };
            assert!(fixes.windows(2).all(|pair| pair[0].end <= pair[1].start));
            assert_eq!(apply(original, &outcome), shown);
        }
    }

    #[test]
    fn insertions_before_and_after_one_word_are_one_fix() {
        let check = |sentence: &str, text: &str, changes: Value| {
            let fix = serde_json::from_value(json!({"id": 1, "text": text, "changes": changes}));
            evaluate(sentence, &mask(sentence), &fix.unwrap(), 1.0)
        };
        let sentence = "We read book but they left.";
        let text = "We read a book, but they left.";
        let article = json!({"old": "book", "new": "a book", "why": "One book.", "zh": "缺冠词。"});
        let comma = json!({"old": "book", "new": "book,", "why": "Two clauses.", "zh": "缺逗号。"});

        let outcome = check(sentence, text, json!([article, comma]));
        assert_eq!(apply(sentence, &outcome), text);
        let Outcome::Fixed(fixes) = outcome else {
            panic!("not fixed");
        };
        assert_eq!(fixes.len(), 1);
        assert_eq!((fixes[0].start, fixes[0].end), (8, 12));
        assert_eq!(fixes[0].replacement, "a book,");
        assert_eq!(fixes[0].why, "One book. Two clauses.\n缺冠词。缺逗号。");

        let outcome = check(sentence, text, json!([article]));
        assert_eq!(outcome, Outcome::Rejected(Rejection::MissingReason));

        let brackets = json!([{"old": "cat", "new": "(cat)", "why": "An aside."}]);
        let Outcome::Fixed(fixes) = check("I like cat a lot.", "I like (cat) a lot.", brackets)
        else {
            panic!("not fixed");
        };
        assert_eq!(fixes.len(), 1);
        assert_eq!(fixes[0].replacement, "(cat)");
        assert_eq!(fixes[0].why, "An aside.");
    }
}
