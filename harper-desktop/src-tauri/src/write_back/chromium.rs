//! Chromium accepts AX selections but can ignore AX text writes. Use native
//! input for the selected range, following harperSwift 12ad90cb and f50c26c5.
use super::selection::{check_snapshot, checked_edit};
use super::{CFRange, Editor, TextResult};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::TextEdit;
use std::time::{Duration, Instant};

/// Maps the selection of one edit: the target, the snapshot, the span, the suggestion and the range.
pub type MapRange<E> = fn(&E, &str, Span<char>, &Suggestion, CFRange) -> TextResult<CFRange>;

/// The user's selection around one edit, in the text that the edit leaves.
#[derive(Clone, Copy)]
pub struct Caret {
    /// Where the typing left it.
    now: CFRange,
    /// Where the user had it.
    home: CFRange,
}

/// Applies one suggestion, then returns the caret to where the user had it.
pub fn apply_native_suggestion<E: Editor>(
    target: &E,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    map_range: MapRange<E>,
) -> TextResult<()> {
    let next_target = target.clone();
    apply_native_edit(
        target,
        snapshot,
        span,
        suggestion,
        None,
        |range| map_range(target, snapshot, span, suggestion, range),
        move |updated, caret| return_caret(&next_target, updated, caret),
    )
}

/// Types the edits one at a time, the last one first so that the offsets of the others stay valid.
/// Each edit passes the same checks as a single suggestion, and the next one starts only after the
/// editor shows the previous one, with the caret where that typing left it. Only the changed text is typed, which keeps the formatting of the
/// text between the edits.
pub fn apply_native_edits<E: Editor>(
    target: &E,
    snapshot: &str,
    mut edits: Vec<TextEdit>,
    caret: Option<Caret>,
    map_range: MapRange<E>,
) -> TextResult<()> {
    // Refuse text that cannot be typed before the first edit, not between two.
    for edit in &edits {
        typing_chunks(&edit.text)?;
    }
    let Some(edit) = edits.pop() else {
        return Ok(());
    };
    let suggestion = edit_suggestion(&edit);
    let next_target = target.clone();
    let mut edits = Some(edits);
    apply_native_edit(
        target,
        snapshot,
        edit.span,
        &suggestion,
        caret,
        |range| map_range(target, snapshot, edit.span, &suggestion, range),
        move |updated, caret| {
            if edits.as_ref().is_none_or(Vec::is_empty) {
                return return_caret(&next_target, updated, caret);
            }
            // An editor can show the new text before it moves the caret.
            if next_target.selected_range()? != caret.now {
                return Ok(false);
            }
            let rest = edits.take().unwrap_or_default();
            apply_native_edits(&next_target, updated, rest, Some(caret), map_range)?;
            Ok(true)
        },
    )
}

fn edit_suggestion(edit: &TextEdit) -> Suggestion {
    let text = edit.text.chars().collect();
    if edit.span.is_empty() {
        Suggestion::InsertAfter(text)
    } else {
        Suggestion::ReplaceWith(text)
    }
}

/// The suggestion is already in the text, so a caret that cannot move is not a failed write.
fn return_caret<E: Editor>(target: &E, text: &str, caret: Caret) -> TextResult<bool> {
    if caret.now != caret.home {
        let target = target.clone();
        let text = text.to_owned();
        let give_up = Instant::now() + Duration::from_millis(200);
        // The later deadline lets this step give up by itself, without a warning.
        super::pending::schedule(give_up + Duration::from_secs(1), move || {
            let moved = move_caret_home(&target, &text, caret).unwrap_or_else(|error| {
                eprintln!("Unable to return the caret: {error}");
                true
            });
            Ok(moved || Instant::now() >= give_up)
        })?;
    }
    Ok(true)
}

fn move_caret_home(target: &impl Editor, text: &str, caret: Caret) -> TextResult<bool> {
    let _timeout = target.limit_wait()?;
    verify(target, text)?;
    if target.selected_range()? != caret.now {
        return Ok(false);
    }
    target.check_focus()?;
    target.check_guard()?;
    target.set_selected_range(caret.home)?;
    Ok(true)
}

/// Where a selection lands when `replaced` becomes text that ends at `end`.
fn shift_selection(selection: CFRange, replaced: CFRange, end: isize) -> CFRange {
    let replaced_end = replaced.location + replaced.length;
    let shift = |offset: isize| {
        if offset >= replaced_end {
            offset - replaced_end + end
        } else if offset > replaced.location {
            end
        } else {
            offset
        }
    };
    let start = shift(selection.location);
    CFRange {
        location: start,
        length: shift(selection.location + selection.length) - start,
    }
}

struct Selection<E: Editor> {
    target: E,
    original: CFRange,
    requested: CFRange,
    restore: bool,
}

impl<E: Editor> Drop for Selection<E> {
    fn drop(&mut self) {
        if self.restore
            && self.original != self.requested
            && let Ok(_timeout) = self.target.limit_wait()
            && self.target.check_focus().is_ok()
            && self.target.selected_range().ok() == Some(self.requested)
        {
            let _ = self.target.set_selected_range(self.original);
        }
    }
}

fn verify(target: &impl Editor, snapshot: &str) -> TextResult<()> {
    target.check_focus()?;
    target.check_guard()?;
    check_snapshot(snapshot, &target.read_text()?)?;
    target.check_guard()
}

fn verify_selection(
    expected: &str,
    actual: Option<&str>,
    requested: CFRange,
    current: CFRange,
) -> TextResult<()> {
    if actual != Some(expected) || requested != current {
        return Err("selection changed".into());
    }
    Ok(())
}

/// Only Discord needs to map layout newlines to selectable text.
///
/// `caret` is what an earlier edit left and must still be there, and `then` gets the text and the
/// caret that this edit leaves. It returns `false` to be called again.
fn apply_native_edit<E: Editor>(
    target: &E,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    caret: Option<Caret>,
    map_range: impl FnOnce(CFRange) -> TextResult<CFRange>,
    mut then: impl FnMut(&str, Caret) -> TextResult<bool> + 'static,
) -> TextResult<()> {
    target.check_guard()?;
    target.check_focus()?;
    target.check_guard()?;
    let current = target.read_text()?;
    let (range, text) = checked_edit(snapshot, &current, span.start..span.end, suggestion)?;
    let range = map_range(range)?;
    if range.length == 0 && text.is_empty() {
        let now = target.selected_range()?;
        let home = caret.map_or(now, |caret| caret.home);
        then(snapshot, Caret { now, home })?;
        return Ok(());
    }
    // Prepare every event before touching the user's selection.
    let events = typing_chunks(&text)?
        .into_iter()
        .map(E::typing_events)
        .collect::<TextResult<Vec<_>>>()?;
    let mut selected = Selection {
        target: target.clone(),
        original: target.selected_range()?,
        requested: range,
        restore: false,
    };
    // Compare the selection that is restored and awaited below, so that no move goes unseen.
    if caret.is_some_and(|caret| caret.now != selected.original) {
        return Err("selection changed between edits".into());
    }
    let start = if matches!(suggestion, Suggestion::InsertAfter(_)) {
        span.end
    } else {
        span.start
    };
    let expected = snapshot
        .chars()
        .skip(start)
        .take(span.end - start)
        .collect::<String>();
    let mut chars = snapshot.chars().collect();
    suggestion.apply(span, &mut chars);
    let updated = chars.into_iter().collect::<String>();
    let offset = snapshot
        .chars()
        .take(start)
        .map(char::len_utf8)
        .sum::<usize>();
    let replacement = offset..offset + text.len();
    let snapshot = snapshot.to_owned();
    verify(target, &snapshot)?;
    target.check_focus()?;
    target.check_guard()?;
    let deadline = Instant::now() + Duration::from_millis(300);
    if target.selected_range()? != selected.original {
        return Err("selection changed before edit".into());
    }
    target.check_guard()?;
    selected.restore = true;
    target.set_selected_range(range)?;
    let end = range.location + text.encode_utf16().count() as isize;
    let home = caret.map_or(selected.original, |caret| caret.home);
    let caret_after = Caret {
        now: CFRange {
            location: end,
            length: 0,
        },
        home: shift_selection(home, range, end),
    };
    let mut then = Some(then);
    super::pending::schedule(deadline, move || {
        let target = &selected.target;
        let _timeout = target.limit_wait()?;
        verify(target, &snapshot)?;
        let current = target.selected_range()?;
        if current == selected.original && current != range {
            return Ok(false);
        }
        target.check_guard()?;
        let actual = target.selected_text()?;
        verify_selection(
            &expected,
            actual.as_deref(),
            range,
            target.selected_range()?,
        )?;
        target.check_focus()?;
        target.check_guard()?;
        super::pending::check_deadline(deadline)?;
        selected.restore = false;
        // Never yield or stop between chunks once posting has begun.
        for event in &events {
            target.post(event);
        }
        let target = target.clone();
        let updated = updated.clone();
        let snapshot = snapshot.clone();
        let replacement = replacement.clone();
        let mut then = then.take().ok_or("edit already posted")?;
        super::pending::schedule(Instant::now() + Duration::from_millis(400), move || {
            let _timeout = target.limit_wait()?;
            target.check_focus()?;
            target.check_guard()?;
            let actual = target.read_text()?;
            if !confirm_edit(&snapshot, &updated, replacement.clone(), &actual)? {
                return Ok(false);
            }
            then(&updated, caret_after)
        })?;
        Ok(true)
    })
}

fn confirm_edit(
    before: &str,
    expected: &str,
    replacement: std::ops::Range<usize>,
    actual: &str,
) -> TextResult<bool> {
    if actual == expected {
        return Ok(true);
    }
    if actual == before {
        return Ok(false);
    }
    // Only the replacement can be incomplete. Both surrounding slices must be intact.
    if let Some(partial) = actual
        .strip_prefix(&expected[..replacement.start])
        .and_then(|rest| rest.strip_suffix(&expected[replacement.end..]))
        && expected[replacement].starts_with(partial)
    {
        return Ok(false);
    }
    Err("unexpected editor value".into())
}

fn typing_chunks(text: &str) -> TextResult<Vec<&str>> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (offset, ch) in text.char_indices() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            return Err("unsafe keyboard input".into());
        }
        if units + ch.len_utf16() > 20 {
            chunks.push(&text[start..offset]);
            start = offset;
            units = 0;
        }
        units += ch.len_utf16();
    }
    // An empty replacement still needs one delete event.
    chunks.push(&text[start..]);
    Ok(chunks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_for_partial_readback_only_with_intact_surrounding_text() {
        let before = "😃 cat!";
        let expected = "😃 an exceptionally long replacement!";
        let check =
            |actual: &str| confirm_edit(before, expected, "😃 ".len()..expected.len() - 1, actual);
        assert!(!check(before).unwrap());
        assert!(!check("😃 an exceptionally lon!").unwrap());
        assert!(check(expected).unwrap());
        assert!(check("😃 another word!").is_err());
        assert!(check("😃 an exceptionally lon?").is_err());
        assert!(check("an exceptionally lon!").is_err());
        assert!(confirm_edit("cat", "", 0..0, "").unwrap());
    }

    #[test]
    fn chunks_preserve_surrogates_and_one_delete() {
        assert_eq!(typing_chunks("").unwrap(), [""]);
        assert_eq!(
            typing_chunks("123456789012345678😃x").unwrap(),
            ["123456789012345678😃", "x"]
        );
        assert_eq!(
            typing_chunks("1234567890123456789😃").unwrap(),
            ["1234567890123456789", "😃"]
        );
        let text = "a😃".repeat(45);
        let chunks = typing_chunks(&text).unwrap();
        assert_eq!(chunks.concat(), text);
        assert!(
            chunks
                .iter()
                .all(|chunk| chunk.encode_utf16().count() <= 20)
        );
    }

    #[test]
    fn refuses_controls_even_in_later_chunks() {
        for ch in ['\n', '\t', '\r', '\0', '\u{2028}', '\u{2029}'] {
            assert!(typing_chunks(&format!("{}{ch}", "a".repeat(42))).is_err());
        }
    }

    #[test]
    fn rejects_script_selection_changes_and_missing_readback() {
        let range = CFRange {
            location: 2,
            length: 3,
        };
        let moved = CFRange {
            location: 9,
            length: 3,
        };
        assert!(verify_selection("cat", Some("cat"), range, range).is_ok());
        assert!(verify_selection("cat", Some("cat"), range, moved).is_err());
        assert!(verify_selection("cat", Some("dog"), range, range).is_err());
        assert!(verify_selection("cat", None, range, range).is_err());
    }
}
