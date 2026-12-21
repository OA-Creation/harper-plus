use super::TextResult;
use core_foundation::base::CFRange;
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
