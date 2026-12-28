use super::{CFRange, Editor, TextResult};
use crate::read_gate::ReadGate;
use harper_core::linting::Suggestion;
use std::ops::Range;

/// AX counts UTF-16 units. Consume exactly the requested characters so invalid
/// endpoints cannot silently turn into the end of the editor.
pub fn utf16_range(text: &str, span: Range<usize>) -> Option<CFRange> {
    let len = span.end.checked_sub(span.start)?;
    let mut chars = text.chars();
    let mut units = |count: usize| {
        (0..count).try_fold(0isize, |sum, _| {
            Some(sum + chars.next()?.len_utf16() as isize)
        })
    };
    Some(CFRange {
        location: units(span.start)?,
        length: units(len)?,
    })
}

/// Where the cursor is in `text`, in characters. `None` unless the editor confirms the whole text
/// before it, because some editors leave out line breaks when they count a selection.
pub fn cursor_offset(target: &impl Editor, text: &str, gate: &ReadGate<'_>) -> Option<usize> {
    let selection = gate.read(|| target.selected_range())?.ok()?;
    let mut left = usize::try_from(selection.location.checked_add(selection.length)?).ok()?;
    let mut chars = text.chars();
    let mut before = String::new();
    while left > 0 {
        let c = chars.next()?;
        left = left.checked_sub(c.len_utf16())?;
        before.push(c);
    }
    let offset = before.chars().count();
    // The cursor can be before or after a break that is left out.
    before.extend(chars.next().filter(|c| *c == '\n'));
    let range = CFRange {
        location: 0,
        length: before.encode_utf16().count() as isize,
    };
    (before.is_empty() || gate.read(|| target.string_for_range(range))?? == before)
        .then_some(offset)
}

/// A visible character on the line that has the cursor, the closest one before it if possible.
pub fn char_on_cursor_line(text: &str, cursor: usize) -> Option<usize> {
    let chars: Vec<char> = text.chars().collect();
    let is_break = |c: &&char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let (before, after) = chars.split_at_checked(cursor)?;
    let mut before = before.iter().rev().take_while(|c| !is_break(c));
    let mut after = after.iter().take_while(|c| !is_break(c));
    before
        .position(|c| !c.is_whitespace())
        .map(|back| cursor - back - 1)
        .or_else(|| Some(cursor + after.position(|c| !c.is_whitespace())?))
}

pub fn check_snapshot(snapshot: &str, current: &str) -> TextResult<()> {
    if snapshot != current {
        return Err("editor text changed".into());
    }
    Ok(())
}

pub fn checked_edit(
    snapshot: &str,
    current: &str,
    span: Range<usize>,
    suggestion: &Suggestion,
) -> TextResult<(CFRange, String)> {
    check_snapshot(snapshot, current)?;
    let mut range = utf16_range(snapshot, span).ok_or("invalid suggestion span")?;
    let replacement = match suggestion {
        Suggestion::InsertAfter(text) => {
            range.location += range.length;
            range.length = 0;
            text.iter().collect()
        }
        Suggestion::Remove => String::new(),
        Suggestion::ReplaceWith(text) => text.iter().collect(),
    };
    Ok((range, replacement))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_surrogate_pairs_before_and_inside_selection() {
        let text = "😃a🦀b";
        let suggestion = Suggestion::ReplaceWith(vec!['好']);
        let (range, replacement) = checked_edit(text, text, 1..3, &suggestion).unwrap();
        assert_eq!(
            range,
            CFRange {
                location: 2,
                length: 3
            }
        );
        assert_eq!(replacement, "好");
    }

    #[test]
    fn the_cursor_line_is_found_by_a_visible_character() {
        let text = "One two  \n  three\n\nfour";
        for (cursor, expected) in [
            (0, Some(0)),
            (4, Some(2)),
            (9, Some(6)),
            (10, Some(12)),
            (17, Some(16)),
            (18, None),
            (19, Some(19)),
            (23, Some(22)),
            (24, None),
        ] {
            assert_eq!(char_on_cursor_line(text, cursor), expected, "{cursor}");
        }
        assert_eq!(char_on_cursor_line("", 0), None);
    }

    #[test]
    fn inserts_after_emoji_without_selecting_it() {
        let text = "a😃";
        let suggestion = Suggestion::InsertAfter(vec!['!']);
        let (range, replacement) = checked_edit(text, text, 1..2, &suggestion).unwrap();
        assert_eq!(
            range,
            CFRange {
                location: 3,
                length: 0
            }
        );
        assert_eq!(replacement, "!");
    }

    #[test]
    fn refuses_invalid_character_offsets_even_for_insertions() {
        let text = "😃";
        let reversed = Range { start: 1, end: 0 };
        for span in [reversed, 0..2, 2..2, 1..usize::MAX] {
            assert!(checked_edit(text, text, span, &Suggestion::InsertAfter(vec!['!'])).is_err());
        }
        assert!(utf16_range("", 0..0).is_some());
    }

    #[test]
    fn rejects_edits_anywhere_in_snapshot() {
        for current in ["x bad", "a bad!", "a", ""] {
            assert!(checked_edit("a bad", current, 2..5, &Suggestion::Remove).is_err());
        }
        let (range, replacement) =
            checked_edit("a bad", "a bad", 2..5, &Suggestion::Remove).unwrap();
        assert_eq!(
            range,
            CFRange {
                location: 2,
                length: 3
            }
        );
        assert!(replacement.is_empty());
    }
}
