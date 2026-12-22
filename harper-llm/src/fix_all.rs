//! The pure logic of the "Fix all" action of the suggestion popup.
//!
//! "Fix all" fixes the visible errors of one text field:
//! - Only lints that the popup offers are applied, and only when they have exactly one
//!   suggestion. The display merge hides an LLM lint that overlaps a Harper lint. Such an LLM
//!   lint is never applied, also when the Harper lint has several suggestions or none.
//! - When the AI check is off or not available, only Harper lints are applied.
//! - When a fix conflicts with another fix, the Harper fix wins over the LLM fix. Otherwise the
//!   lint with the lower priority value wins, then the earlier one.
//!
//! The chosen fixes are combined into one edit per line, so that one Undo in most apps reverts
//! a line. An edit never contains a line break: the keyboard write path types the replacement,
//! and a typed line break can send the message in a chat app.
//!
//! Before anything is written, the popup shows a preview of the edits (see [`preview`]): each
//! changed sentence in full, with the removed and the inserted text marked.
//!
//! The functions here do not use the UI or the Accessibility API.

use crate::LLM_ORIGIN_TAG;
use harper_core::Span;
use harper_core::linting::{Lint, Suggestion};

/// A lint that the overlay shows in the text field, with the name of its rule.
#[derive(Debug, Clone, PartialEq)]
pub struct VisibleLint {
    pub rule_name: String,
    pub lint: Lint,
}

/// A sentence that the LLM check sends, and whether its result is in the cache.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmSentence {
    pub span: Span<char>,
    pub text: String,
    pub checked: bool,
}

/// What the LLM check knows about the text.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmState {
    /// The AI check is off, or the model is not available.
    Unavailable,
    /// The sentences of the text (see [`crate::sentences`]).
    Available { sentences: Vec<LlmSentence> },
}

/// Replaces the characters in `span` with `text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub span: Span<char>,
    pub text: String,
}

/// A chosen edit and the message of the lint that it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub edit: TextEdit,
    pub reason: String,
    /// The spans of the lints that this fix settles: its own, and those that lost to it.
    pub settles: Vec<Span<char>>,
}

/// The edit of one line: the range from the first to the last fix of the line, with all its
/// fixes applied. `parts` are the single fixes, for editors that cannot take the combined edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineEdit {
    pub combined: TextEdit,
    pub parts: Vec<TextEdit>,
}

/// The result of [`choose_fixes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// These sentences have a visible error and the LLM has not checked them yet.
    Wait(Vec<String>),
    /// The fixes to apply, sorted by position, without overlaps.
    Ready(Vec<Fix>),
}

/// Chooses the fixes for the visible lints of `text`. See the module documentation.
///
/// A visible error outside every LLM sentence (for example a short sentence or a code block)
/// is not waited for. A fix whose replaced text or new text has a line break is not applied.
pub fn choose_fixes(text: &str, visible: &[VisibleLint], llm: &LlmState) -> Choice {
    let candidates: Vec<Candidate> = match llm {
        LlmState::Unavailable => visible
            .iter()
            .filter(|visible| visible.rule_name != LLM_ORIGIN_TAG)
            .filter_map(Candidate::single_suggestion)
            .collect(),
        LlmState::Available { sentences } => {
            let missing = unchecked_texts(sentences.iter().filter(|sentence| {
                visible
                    .iter()
                    .any(|visible| touches(sentence.span, visible.lint.span))
            }));
            if !missing.is_empty() {
                return Choice::Wait(missing);
            }

            visible
                .iter()
                .filter_map(Candidate::single_suggestion)
                .collect()
        }
    };

    Choice::Ready(resolve_overlaps(text, candidates))
}

/// The texts of the `sentences` that the LLM has not checked yet, each text once, in order.
fn unchecked_texts<'a>(sentences: impl IntoIterator<Item = &'a LlmSentence>) -> Vec<String> {
    sentences
        .into_iter()
        .filter(|sentence| !sentence.checked)
        .fold(Vec::new(), |mut missing, sentence| {
            if !missing.contains(&sentence.text) {
                missing.push(sentence.text.clone());
            }
            missing
        })
}

/// Combines the sorted fixes of each line into one edit. The text between two fixes of a line
/// is kept in the combined replacement.
pub fn line_edits(text: &str, fixes: &[TextEdit]) -> Vec<LineEdit> {
    let chars: Vec<char> = text.chars().collect();

    let lines = fixes
        .iter()
        .fold(Vec::new(), |mut lines: Vec<Vec<TextEdit>>, fix| {
            let same_line = lines
                .last()
                .and_then(|line| line.last())
                .is_some_and(|last| {
                    !chars[last.span.end..fix.span.start]
                        .iter()
                        .copied()
                        .any(is_line_break)
                });
            if same_line {
                lines.last_mut().unwrap().push(fix.clone());
            } else {
                lines.push(vec![fix.clone()]);
            }
            lines
        });

    lines
        .into_iter()
        .map(|parts| {
            let span = Span::new(parts[0].span.start, parts[parts.len() - 1].span.end);
            let (mut combined, cursor) = parts.iter().fold(
                (String::new(), span.start),
                |(mut combined, cursor), part| {
                    combined.extend(&chars[cursor..part.span.start]);
                    combined.push_str(&part.text);
                    (combined, part.span.end)
                },
            );
            combined.extend(&chars[cursor..span.end]);

            LineEdit {
                combined: TextEdit {
                    span,
                    text: combined,
                },
                parts,
            }
        })
        .collect()
}

/// Applies one edit to `text`.
pub fn apply_edit(text: &str, edit: &TextEdit) -> String {
    let chars: Vec<char> = text.chars().collect();

    chars[..edit.span.start]
        .iter()
        .copied()
        .chain(edit.text.chars())
        .chain(chars[edit.span.end..].iter().copied())
        .collect()
}

/// One part of a sentence in the "Fix all" preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewPart {
    /// Text that the edits keep.
    Same(String),
    /// Text that the edits remove.
    Removed(String),
    /// Text that the edits insert.
    Inserted(String),
}

/// The changed sentences of `text` with the changes of `edits` marked, in text order.
///
/// `edits` are the line edits of [`line_edits`]: the preview uses their single fixes, which
/// give the same text as the combined edits. A sentence is shown in full (see
/// `sentence_around`); sentences without a change are not shown. Fixes whose sentences overlap
/// share one entry. Removed and inserted text is reduced to the words that change: a fix that
/// replaces "However" with "However," shows only the inserted comma.
pub fn preview(text: &str, edits: &[LineEdit]) -> Vec<Vec<PreviewPart>> {
    let chars: Vec<char> = text.chars().collect();
    // The fixes are sorted and do not overlap. A fix that breaks this is left out, so that the
    // preview never panics.
    let fixes = edits.iter().flat_map(|edit| &edit.parts).fold(
        Vec::new(),
        |mut fixes: Vec<&TextEdit>, fix| {
            let in_order = fixes
                .last()
                .is_none_or(|last| last.span.end <= fix.span.start);
            if in_order && fix.span.start <= fix.span.end && fix.span.end <= chars.len() {
                fixes.push(fix);
            }
            fixes
        },
    );

    let sentences = fixes.into_iter().fold(
        Vec::new(),
        |mut sentences: Vec<(Span<char>, Vec<&TextEdit>)>, fix| {
            let sentence = sentence_around(&chars, fix.span);
            match sentences.last_mut() {
                Some((span, fixes)) if sentence.start < span.end || sentence == *span => {
                    span.end = span.end.max(sentence.end);
                    fixes.push(fix);
                }
                _ => sentences.push((sentence, vec![fix])),
            }
            sentences
        },
    );

    sentences
        .into_iter()
        .map(|(span, fixes)| {
            let (mut parts, cursor) =
                fixes
                    .into_iter()
                    .fold((Vec::new(), span.start), |(mut parts, cursor), fix| {
                        let same = chars[cursor..fix.span.start].iter().collect();
                        push_part(&mut parts, PreviewPart::Same(same));
                        for part in changed_parts(&chars[fix.span.start..fix.span.end], &fix.text) {
                            push_part(&mut parts, part);
                        }
                        (parts, fix.span.end)
                    });
            push_part(
                &mut parts,
                PreviewPart::Same(chars[cursor..span.end].iter().collect()),
            );
            parts
        })
        .collect()
}

/// The parts of one fix that replaces `old` with `new`: the words at the start and at the end
/// that both texts have stay [`PreviewPart::Same`].
fn changed_parts(old: &[char], new: &str) -> [PreviewPart; 4] {
    let new: Vec<char> = new.chars().collect();
    let start = common_word_start(old, &new);
    let reversed = |chars: &[char]| chars[start..].iter().rev().copied().collect::<Vec<char>>();
    let end = common_word_start(&reversed(old), &reversed(&new));
    let text = |chars: &[char]| chars.iter().collect::<String>();

    [
        PreviewPart::Same(text(&old[..start])),
        PreviewPart::Removed(text(&old[start..old.len() - end])),
        PreviewPart::Inserted(text(&new[start..new.len() - end])),
        PreviewPart::Same(text(&old[old.len() - end..])),
    ]
}

/// The length of the longest common start of `a` and `b` that ends between two words in both,
/// so that a changed word is shown whole.
fn common_word_start(a: &[char], b: &[char]) -> usize {
    let common = a.iter().zip(b).take_while(|(a, b)| a == b).count();

    (0..=common)
        .rev()
        .find(|&len| is_word_boundary(a, len) && is_word_boundary(b, len))
        .unwrap_or(0)
}

/// Whether the position `index` of `chars` is not inside a word.
fn is_word_boundary(chars: &[char], index: usize) -> bool {
    index == 0
        || index == chars.len()
        || !(chars[index - 1].is_alphanumeric() && chars[index].is_alphanumeric())
}

/// Adds `part` to `parts`. An empty part is dropped, and a part of the same kind as the last
/// part is joined to it.
fn push_part(parts: &mut Vec<PreviewPart>, part: PreviewPart) {
    let text = match &part {
        PreviewPart::Same(text) | PreviewPart::Removed(text) | PreviewPart::Inserted(text) => text,
    };
    if text.is_empty() {
        return;
    }

    match (parts.last_mut(), part) {
        (Some(PreviewPart::Same(last)), PreviewPart::Same(text))
        | (Some(PreviewPart::Removed(last)), PreviewPart::Removed(text))
        | (Some(PreviewPart::Inserted(last)), PreviewPart::Inserted(text)) => last.push_str(&text),
        (_, part) => parts.push(part),
    }
}
/// The sentence around `span` in `chars`, without whitespace at its ends. A span over two
/// sentences gives both sentences.
fn sentence_around(chars: &[char], span: Span<char>) -> Span<char> {
    let span_start = span.start.min(chars.len());
    let span_end = span.end.clamp(span_start, chars.len());

    let start = (0..span_start)
        .rev()
        .find(|&index| ends_sentence(chars, index))
        .map_or(0, |index| index + 1);
    let end = (span_end.max(1) - 1..chars.len())
        .skip_while(|&index| index < span_start)
        .find(|&index| ends_sentence(chars, index) && index + 1 >= span_end)
        .map_or(chars.len(), |index| index + 1);

    let start = (start..span_start)
        .find(|&index| !chars[index].is_whitespace())
        .unwrap_or(span_start);
    let end = (span_end..end)
        .rev()
        .find(|&index| !chars[index].is_whitespace())
        .map_or(span_end, |index| index + 1);

    Span::new(start, end)
}

/// Whether the char at `index` is the last char of a sentence: a line break, or a final
/// punctuation mark that whitespace or the end of the text follows.
fn ends_sentence(chars: &[char], index: usize) -> bool {
    match chars[index] {
        '\n' | '\r' | '\u{2028}' | '\u{2029}' => true,
        '.' | '!' | '?' => chars.get(index + 1).is_none_or(|next| next.is_whitespace()),
        _ => false,
    }
}

/// A possible fix and its rank: lower ranks win when two fixes overlap.
struct Candidate {
    /// The span of the lint. An `InsertAfter` edit is empty at its end, but it fixes this text.
    lint_span: Span<char>,
    fix: Fix,
    /// `false` for Harper fixes, so they sort first. Then the lint priority, then the position.
    rank: (bool, u8, usize, usize),
}

impl Candidate {
    /// The fix of a lint with exactly one suggestion.
    fn single_suggestion(visible: &VisibleLint) -> Option<Self> {
        let lint = &visible.lint;
        let [suggestion] = lint.suggestions.as_slice() else {
            return None;
        };
        let edit = suggestion_edit(lint.span, suggestion);
        let is_llm = visible.rule_name == LLM_ORIGIN_TAG;
        let rank = (is_llm, lint.priority, edit.span.start, edit.span.end);

        Some(Self {
            lint_span: lint.span,
            fix: Fix {
                edit,
                reason: lint.message.clone(),
                settles: vec![lint.span],
            },
            rank,
        })
    }

    /// Whether the two candidates fix the same text: their lints overlap, their edits change the
    /// same text, or both fill the same gap between two words.
    fn conflicts_with(&self, other: &Self, chars: &[char]) -> bool {
        self.lint_span.overlaps_with(other.lint_span)
            || conflicts(self.fix.edit.span, other.fix.edit.span)
            || repeats_words(chars, &self.fix.edit, &other.fix.edit)
            || match (self.rank.0, other.rank.0) {
                (false, true) => fill_same_gap(chars, &self.fix.edit, &other.fix.edit),
                (true, false) => fill_same_gap(chars, &other.fix.edit, &self.fix.edit),
                _ => false,
            }
    }
}

/// The edit that `suggestion` makes on the lint at `span`.
fn suggestion_edit(span: Span<char>, suggestion: &Suggestion) -> TextEdit {
    match suggestion {
        Suggestion::ReplaceWith(text) => TextEdit {
            span,
            text: text.iter().collect(),
        },
        Suggestion::Remove => TextEdit {
            span,
            text: String::new(),
        },
        Suggestion::InsertAfter(text) => TextEdit {
            span: Span::new(span.end, span.end),
            text: text.iter().collect(),
        },
    }
}

/// Keeps the best candidate of each group of overlapping candidates and returns the kept fixes
/// sorted by position. Identical edits overlap, so they are applied once.
fn resolve_overlaps(text: &str, mut candidates: Vec<Candidate>) -> Vec<Fix> {
    let chars: Vec<char> = text.chars().collect();
    candidates.sort_by_key(|candidate| candidate.rank);

    let mut kept: Vec<Fix> = candidates
        .into_iter()
        .filter(|candidate| is_safe(&chars, &candidate.fix.edit))
        .fold(Vec::new(), |mut kept: Vec<Candidate>, candidate| {
            match kept
                .iter_mut()
                .find(|other| other.conflicts_with(&candidate, &chars))
            {
                Some(winner) => winner.fix.settles.push(candidate.lint_span),
                None => kept.push(candidate),
            }
            kept
        })
        .into_iter()
        .map(|candidate| candidate.fix)
        .collect();

    kept.sort_by_key(|fix| (fix.edit.span.start, fix.edit.span.end));
    kept
}

/// Whether the edit changes something, fits in the text, has no line break in its range and no
/// line break or other control character in its new text.
fn is_safe(chars: &[char], edit: &TextEdit) -> bool {
    edit.span.start <= edit.span.end
        && edit.span.end <= chars.len()
        && !chars[edit.span.start..edit.span.end]
            .iter()
            .copied()
            .any(is_line_break)
        && !edit
            .text
            .chars()
            .any(|c| c.is_control() || is_line_break(c))
        && !edit
            .text
            .chars()
            .eq(chars[edit.span.start..edit.span.end].iter().copied())
}

/// Whether two edits change the same text. An empty span is an insertion: it conflicts with an
/// insertion at the same place and with an edit that contains its place, but not with an edit
/// that starts or ends at its place.
fn conflicts(a: Span<char>, b: Span<char>) -> bool {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => a.start == b.start,
        (true, false) => b.start < a.start && a.start < b.end,
        (false, true) => a.start < b.start && b.start < a.end,
        (false, false) => a.start < b.end && b.start < a.end,
    }
}

/// Whether two edits with only whitespace between them write the same words twice. A Harper lint
/// inserts a missing word after the word before it, but an LLM lint puts it on the word after it
/// (see [`crate::diff::anchor_insertion`]): "want" + " to" and "go" -> "to go".
fn repeats_words(chars: &[char], a: &TextEdit, b: &TextEdit) -> bool {
    let (first, second) = if (a.span.start, a.span.end) <= (b.span.start, b.span.end) {
        (a, b)
    } else {
        (b, a)
    };
    if !only_whitespace_between(chars, first, second) {
        return false;
    }

    let words =
        |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_lowercase).collect() };
    let repeats = |first: &[String], second: &[String], count: usize| {
        first.len() >= count && second.len() >= count && first.ends_with(&second[..count])
    };
    let (first_new, second_new) = (words(&first.text), words(&second.text));
    let (first_old, second_old) = (
        words(&replaced_text(chars, first)),
        words(&replaced_text(chars, second)),
    );

    (1..=first_new.len()).any(|count| {
        repeats(&first_new, &second_new, count) && !repeats(&first_old, &second_old, count)
    })
}

/// Whether the `local` edit inserts text next to the `llm` edit, and the LLM edit also adds words
/// or puts punctuation there. "how" + " to" and "fix" -> "you fix" would give "how to you fix".
/// A local comma and an LLM edit that only changes or adds words are different fixes.
fn fill_same_gap(chars: &[char], local: &TextEdit, llm: &TextEdit) -> bool {
    let after = only_whitespace_between(chars, local, llm);
    if !after && !only_whitespace_between(chars, llm, local) {
        return false;
    }
    let (local_old, llm_old) = (replaced_text(chars, local), replaced_text(chars, llm));
    let inserted = if after {
        local.text.strip_prefix(&local_old)
    } else {
        local.text.strip_suffix(&local_old)
    };
    let edge = |text: &str| {
        let mut chars = text.trim().chars();
        if after {
            chars.next()
        } else {
            chars.next_back()
        }
    };
    let new_edge = edge(&llm.text);
    let word_count = |text: &str| {
        let has_letter = |word: &&str| word.contains(char::is_alphanumeric);
        text.split_whitespace().filter(has_letter).count()
    };

    inserted.is_some_and(|inserted| {
        word_count(inserted) > 0 && word_count(&llm.text) > word_count(&llm_old)
            || new_edge != edge(&llm_old) && new_edge.is_some_and(|edge| !edge.is_alphanumeric())
    })
}

/// The text that `edit` replaces.
fn replaced_text(chars: &[char], edit: &TextEdit) -> String {
    chars[edit.span.start..edit.span.end].iter().collect()
}

/// Whether `first` ends before `second` starts, with nothing but whitespace between them.
fn only_whitespace_between(chars: &[char], first: &TextEdit, second: &TextEdit) -> bool {
    chars
        .get(first.span.end..second.span.start)
        .is_some_and(|gap| gap.iter().all(|c| c.is_whitespace()))
}

/// Whether a visible lint at `lint` is part of the sentence at `sentence`.
fn touches(sentence: Span<char>, lint: Span<char>) -> bool {
    if lint.is_empty() {
        sentence.start <= lint.start && lint.start <= sentence.end
    } else {
        lint.start < sentence.end && sentence.start < lint.end
    }
}

/// Line separators that editors expose in AXValue.
pub fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_or_empty_changes_are_not_edits() {
        let chars: Vec<char> = "the cat".chars().collect();
        let edit = |text: &str| TextEdit {
            span: Span::new(0, 3),
            text: text.to_owned(),
        };

        for text in ["the", "a\tb", "a\u{85}", "a\n"] {
            assert!(!is_safe(&chars, &edit(text)), "{text:?}");
        }
        assert!(is_safe(&chars, &edit("The")));
    }

    /// The span of the `nth` occurrence (from 0) of `word` in `text`, in characters.
    fn span_of(text: &str, word: &str, nth: usize) -> Span<char> {
        let (byte, _) = text.match_indices(word).nth(nth).unwrap();
        let start = text[..byte].chars().count();
        Span::new(start, start + word.chars().count())
    }

    fn replace(text: &str) -> Suggestion {
        Suggestion::ReplaceWith(text.chars().collect())
    }

    fn lint(span: Span<char>, suggestions: Vec<Suggestion>) -> Lint {
        Lint {
            span,
            suggestions,
            ..Lint::default()
        }
    }

    fn harper(span: Span<char>, suggestions: Vec<Suggestion>) -> VisibleLint {
        VisibleLint {
            rule_name: "SpellCheck".to_owned(),
            lint: lint(span, suggestions),
        }
    }

    fn visible_llm(span: Span<char>, replacement: &str) -> VisibleLint {
        VisibleLint {
            rule_name: LLM_ORIGIN_TAG.to_owned(),
            lint: llm(span, replacement),
        }
    }

    fn llm(span: Span<char>, replacement: &str) -> Lint {
        Lint {
            priority: 200,
            ..lint(span, vec![replace(replacement)])
        }
    }

    /// One sentence that covers the whole text.
    fn whole(text: &str, checked: bool) -> Vec<LlmSentence> {
        vec![LlmSentence {
            span: Span::new(0, text.chars().count()),
            text: text.to_owned(),
            checked,
        }]
    }

    fn ready(choice: Choice) -> Vec<TextEdit> {
        match choice {
            Choice::Ready(fixes) => fixes.into_iter().map(|fix| fix.edit).collect(),
            Choice::Wait(missing) => panic!("waits for {missing:?}"),
        }
    }

    /// Applies the sorted, non-overlapping edits from the last to the first.
    fn apply_all(text: &str, edits: &[TextEdit]) -> String {
        edits
            .iter()
            .rev()
            .fold(text.to_owned(), |text, edit| apply_edit(&text, edit))
    }

    fn fixed(text: &str, visible: &[VisibleLint], llm: &LlmState) -> String {
        apply_all(text, &ready(choose_fixes(text, visible, llm)))
    }

    const TEXT: &str = "Yesterday I goed to the stor.";

    #[test]
    fn harper_lint_without_a_single_fix_is_left_to_the_user() {
        for suggestions in [vec![], vec![replace("store"), replace("star")]] {
            let visible = [
                harper(span_of(TEXT, "stor", 0), suggestions),
                visible_llm(span_of(TEXT, "goed", 0), "went"),
            ];
            let llm_state = LlmState::Available {
                sentences: whole(TEXT, true),
            };

            assert_eq!(
                fixed(TEXT, &visible, &llm_state),
                "Yesterday I went to the stor."
            );
        }
    }

    #[test]
    fn unavailable_llm_gives_only_single_suggestion_harper_lints() {
        let visible = [
            harper(span_of(TEXT, "goed", 0), vec![replace("went")]),
            harper(
                span_of(TEXT, "stor", 0),
                vec![replace("store"), replace("star")],
            ),
            visible_llm(span_of(TEXT, "Yesterday", 0), "Today"),
        ];

        assert_eq!(
            fixed(TEXT, &visible, &LlmState::Unavailable),
            "Yesterday I went to the stor."
        );
    }

    #[test]
    fn harper_fix_wins_a_conflict_with_an_llm_fix() {
        // The lints do not overlap, so both are visible, but they insert at the same place.
        let text = "However we left.";
        let comma = |rule_name: &str, span, reason: &str| VisibleLint {
            rule_name: rule_name.to_owned(),
            lint: Lint {
                message: reason.to_owned(),
                ..lint(span, vec![Suggestion::InsertAfter(vec![','])])
            },
        };
        let visible = [
            comma(LLM_ORIGIN_TAG, Span::new(7, 7), "AI reason"),
            comma("Comma", Span::new(0, 7), "Harper reason"),
        ];
        let llm_state = LlmState::Available {
            sentences: whole(text, true),
        };

        assert_eq!(
            choose_fixes(text, &visible, &llm_state),
            Choice::Ready(vec![Fix {
                edit: edit(Span::new(7, 7), ","),
                reason: "Harper reason".to_owned(),
                settles: vec![Span::new(0, 7), Span::new(7, 7)],
            }])
        );
    }

    /// The text after a Harper lint on `before` inserts `inserted` and an LLM lint replaces
    /// `after` with `replacement`.
    fn fixed_around_a_gap(
        text: &str,
        (before, inserted): (&str, &str),
        (after, replacement): (&str, &str),
    ) -> String {
        let visible = [
            harper(
                span_of(text, before, 0),
                vec![Suggestion::InsertAfter(inserted.chars().collect())],
            ),
            visible_llm(span_of(text, after, 0), replacement),
        ];
        let llm_state = LlmState::Available {
            sentences: whole(text, true),
        };
        fixed(text, &visible, &llm_state)
    }

    #[test]
    fn a_missing_word_is_inserted_once() {
        for replacement in ["to go", "to going", "you to go", ", go"] {
            assert_eq!(
                fixed_around_a_gap("I want go home.", ("want", " to"), ("go", replacement)),
                "I want to go home.",
                "{replacement}"
            );
        }
        for replacement in ["to fix", "you fix", "I can fix"] {
            assert_eq!(
                fixed_around_a_gap("I know how fix it.", ("how", " to"), ("fix", replacement)),
                "I know how to fix it.",
                "{replacement}"
            );
        }
        // The LLM lint starts where the Harper lint ends.
        assert_eq!(
            fixed_around_a_gap("I want go home.", ("want", " to"), (" go", " you go")),
            "I want to go home."
        );
    }

    #[test]
    fn a_local_word_before_its_lint_wins_over_an_llm_word_after_the_word_before() {
        let text = "I want go home.";
        let visible = [
            harper(span_of(text, "go", 0), vec![replace("to go")]),
            visible_llm(span_of(text, "want", 0), "want you"),
        ];
        let llm_state = LlmState::Available {
            sentences: whole(text, true),
        };

        assert_eq!(fixed(text, &visible, &llm_state), "I want to go home.");
    }

    #[test]
    fn different_fixes_on_both_sides_of_a_space_are_both_applied() {
        assert_eq!(
            fixed_around_a_gap("However wee left.", ("However", ","), ("wee", "we")),
            "However, we left."
        );
        assert_eq!(
            fixed_around_a_gap("However you left.", ("However", ","), ("you", "then you")),
            "However, then you left."
        );
        assert_eq!(
            fixed_around_a_gap("I want go home.", ("want", " to"), ("go", "drive")),
            "I want to drive home."
        );
    }

    #[test]
    fn unchecked_sentence_with_visible_error_waits() {
        let text = "We goed home. They buyed bread.";
        let visible = [harper(span_of(text, "buyed", 0), vec![replace("bought")])];
        let llm_state = LlmState::Available {
            sentences: vec![
                LlmSentence {
                    span: Span::new(0, 13),
                    text: "We goed home.".to_owned(),
                    checked: false,
                },
                LlmSentence {
                    span: Span::new(14, 31),
                    text: "They buyed bread.".to_owned(),
                    checked: false,
                },
            ],
        };

        assert_eq!(
            choose_fixes(text, &visible, &llm_state),
            Choice::Wait(vec!["They buyed bread.".to_owned()])
        );
    }

    #[test]
    fn fix_with_line_break_is_not_applied() {
        let text = "One two\nthree four";
        let visible = [
            harper(Span::new(4, 9), vec![replace("2 3")]),
            harper(Span::new(0, 3), vec![replace("1\n")]),
            harper(span_of(text, "four", 0), vec![replace("4")]),
        ];

        assert_eq!(
            fixed(text, &visible, &LlmState::Unavailable),
            "One two\nthree 4"
        );
    }

    fn same(text: &str) -> PreviewPart {
        PreviewPart::Same(text.to_owned())
    }

    fn removed(text: &str) -> PreviewPart {
        PreviewPart::Removed(text.to_owned())
    }

    fn inserted(text: &str) -> PreviewPart {
        PreviewPart::Inserted(text.to_owned())
    }

    fn edit(span: Span<char>, text: &str) -> TextEdit {
        TextEdit {
            span,
            text: text.to_owned(),
        }
    }

    /// The preview of `fixes` (sorted, without overlaps) in `text`.
    fn preview_of(text: &str, fixes: &[TextEdit]) -> Vec<Vec<PreviewPart>> {
        preview(text, &line_edits(text, fixes))
    }

    /// The sentence as the preview shows it after the edits.
    fn after(parts: &[PreviewPart]) -> String {
        parts
            .iter()
            .filter_map(|part| match part {
                PreviewPart::Same(text) | PreviewPart::Inserted(text) => Some(text.as_str()),
                PreviewPart::Removed(_) => None,
            })
            .collect()
    }

    /// The sentence as the preview shows it before the edits.
    fn before(parts: &[PreviewPart]) -> String {
        parts
            .iter()
            .filter_map(|part| match part {
                PreviewPart::Same(text) | PreviewPart::Removed(text) => Some(text.as_str()),
                PreviewPart::Inserted(_) => None,
            })
            .collect()
    }

    #[test]
    fn preview_marks_a_replaced_word() {
        let text = "Hi there. Yesterday I goed home. Bye.";

        assert_eq!(
            preview_of(text, &[edit(span_of(text, "goed", 0), "went")]),
            [vec![
                same("Yesterday I "),
                removed("goed"),
                inserted("went"),
                same(" home."),
            ]]
        );
    }

    #[test]
    fn preview_marks_an_insertion() {
        let text = "However we left early.";
        let however = span_of(text, "However", 0);
        let insert_after = suggestion_edit(however, &Suggestion::InsertAfter(vec![',']));

        assert_eq!(
            preview_of(text, &[insert_after]),
            [vec![
                same("However"),
                inserted(","),
                same(" we left early.")
            ]]
        );
    }

    #[test]
    fn preview_marks_a_deletion() {
        let text = "We saw the the cat.";

        assert_eq!(
            preview_of(text, &[edit(span_of(text, "the ", 1), "")]),
            [vec![same("We saw the "), removed("the "), same("cat.")]]
        );
    }

    #[test]
    fn preview_shows_fixes_on_two_lines_as_two_sentences() {
        let text = "Hello,\nwe goed home\nand buyed bread\nBye";
        let fixes = [
            edit(span_of(text, "goed", 0), "went"),
            edit(span_of(text, "buyed", 0), "bought"),
        ];

        let sentences = preview_of(text, &fixes);

        assert_eq!(
            sentences,
            [
                vec![
                    same("we "),
                    removed("goed"),
                    inserted("went"),
                    same(" home")
                ],
                vec![
                    same("and "),
                    removed("buyed"),
                    inserted("bought"),
                    same(" bread")
                ],
            ]
        );
    }

    #[test]
    fn preview_leaves_out_sentences_without_a_change() {
        let text = "One is fine. Two has teh error. Three is fine.";

        let sentences = preview_of(text, &[edit(span_of(text, "teh", 0), "the")]);

        assert_eq!(sentences.len(), 1);
        assert_eq!(before(&sentences[0]), "Two has teh error.");
        assert_eq!(after(&sentences[0]), "Two has the error.");
    }

    #[test]
    fn preview_joins_sentences_that_one_fix_spans() {
        let text = "We left. then we came back. Bye.";
        let fixes = [edit(Span::new(7, 13), ", then")];

        let sentences = preview_of(text, &fixes);

        assert_eq!(sentences.len(), 1);
        assert_eq!(before(&sentences[0]), "We left. then we came back.");
        assert_eq!(after(&sentences[0]), "We left, then we came back.");
    }

    #[test]
    fn preview_gives_the_text_that_the_written_edits_give() {
        let text = "a goed b. c d.\nWe saw the the cat and buyed aples\n\u{1F600} However we stor";
        let fixes = ready(choose_fixes(
            text,
            &[
                harper(span_of(text, "goed", 0), vec![replace("went")]),
                harper(span_of(text, "the ", 1), vec![Suggestion::Remove]),
                harper(span_of(text, "buyed", 0), vec![replace("bought")]),
                harper(span_of(text, "aples", 0), vec![replace("apples")]),
                harper(
                    span_of(text, "However", 0),
                    vec![Suggestion::InsertAfter(vec![','])],
                ),
                harper(span_of(text, "stor", 0), vec![replace("store")]),
            ],
            &LlmState::Unavailable,
        ));
        let edits = line_edits(text, &fixes);
        let combined: Vec<TextEdit> = edits.iter().map(|edit| edit.combined.clone()).collect();
        let written = apply_all(text, &combined);

        // Each shown sentence, with its changes applied, is in the written text in its place.
        let sentences = preview(text, &edits);
        let shown = sentences.iter().fold(text.to_owned(), |shown, sentence| {
            shown.replacen(&before(sentence), &after(sentence), 1)
        });

        assert_eq!(sentences.len(), 3);
        assert_eq!(shown, written);
        assert_eq!(
            written,
            "a went b. c d.\nWe saw the cat and bought apples\n\u{1F600} However, we store"
        );
    }

    #[test]
    fn preview_without_edits_is_empty() {
        assert!(preview(TEXT, &[]).is_empty());
    }

    #[test]
    fn preview_leaves_out_edits_outside_the_text() {
        let text = "We goed.";
        let fixes = vec![
            edit(span_of(text, "goed", 0), "went"),
            edit(Span::new(5, 40), "x"),
        ];
        let edits = vec![LineEdit {
            combined: edit(Span::new(3, 40), "x"),
            parts: fixes,
        }];

        assert_eq!(
            preview(text, &edits),
            [vec![
                same("We "),
                removed("goed"),
                inserted("went"),
                same(".")
            ]]
        );
    }
}
