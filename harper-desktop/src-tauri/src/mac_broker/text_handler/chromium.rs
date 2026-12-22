//! Chromium accepts AX selections but can ignore AX text writes. Use native
//! input for the selected range, following harperSwift 12ad90cb and f50c26c5.
use super::selection::{check_snapshot, checked_edit};
use super::write_guard::{check_focus, limit_wait};
use super::{DefaultTextHandler, TextHandler, TextResult, TextTarget};
use accessibility::{attribute::AXAttribute, ui_element::AXUIElement};
use accessibility_sys::{
    AXValueCreate, AXValueGetTypeID, AXValueGetValue, AXValueRef, kAXSelectedTextAttribute,
    kAXSelectedTextRangeAttribute, kAXValueTypeCFRange,
};
use core_foundation::{
    base::{CFRange, CFType, TCFType},
    string::CFString,
};
use core_graphics::{
    event::{CGEvent, CGEventFlags},
    event_source::{CGEventSource, CGEventSourceStateID},
};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::TextEdit;
use std::time::{Duration, Instant};

pub struct ChromiumTextHandler;

impl TextHandler for ChromiumTextHandler {
    fn read_text(&self, target: &TextTarget) -> TextResult<String> {
        DefaultTextHandler.read_text(target)
    }

    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()> {
        apply_native_edit(target, snapshot, span, suggestion, None, Ok, |_, _| {
            Ok(true)
        })
    }

    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()> {
        apply_native_edits(target, snapshot, edits, None, |_, _, _, _, range| Ok(range))
    }
}

/// Maps the selection of one edit: the target, the snapshot, the span, the suggestion and the range.
pub type MapRange = fn(&TextTarget, &str, Span<char>, &Suggestion, CFRange) -> TextResult<CFRange>;

/// Types the edits one at a time, the last one first so that the offsets of the others stay valid.
/// Each edit passes the same checks as a single suggestion, and the next one starts only after the
/// editor shows the previous one, with the caret where that typing left it. Only the changed text is typed, which keeps the formatting of the
/// text between the edits.
pub fn apply_native_edits(
    target: &TextTarget,
    snapshot: &str,
    mut edits: Vec<TextEdit>,
    caret: Option<CFRange>,
    map_range: MapRange,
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
                return Ok(true);
            }
            // An editor can show the new text before it moves the caret.
            if range_of(&next_target)? != caret {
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

fn selected_range(element: &AXUIElement, selection: &AXAttribute<CFType>) -> TextResult<CFRange> {
    let selected = element.attribute(selection)?;
    let mut actual = CFRange {
        location: 0,
        length: 0,
    };
    if selected.type_of() != unsafe { AXValueGetTypeID() }
        || !unsafe {
            AXValueGetValue(
                selected.as_CFTypeRef() as AXValueRef,
                kAXValueTypeCFRange,
                (&mut actual as *mut CFRange).cast(),
            )
        }
        || actual.location < 0
        || actual.length < 0
    {
        return Err("invalid selection readback".into());
    }
    Ok(actual)
}

fn set_range(target: &TextTarget, range: CFRange) -> TextResult<()> {
    let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
    if raw.is_null() {
        return Err("invalid selection".into());
    }
    let value = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
    let selection = AXAttribute::new(&CFString::new(kAXSelectedTextRangeAttribute));
    target.element.set_attribute(&selection, value)?;
    Ok(())
}

fn range_of(target: &TextTarget) -> TextResult<CFRange> {
    selected_range(
        &target.element,
        &AXAttribute::new(&CFString::new(kAXSelectedTextRangeAttribute)),
    )
}

struct Selection {
    target: TextTarget,
    original: CFRange,
    requested: CFRange,
    restore: bool,
}

impl Drop for Selection {
    fn drop(&mut self) {
        if self.restore
            && self.original != self.requested
            && let Ok(_timeout) = limit_wait(&self.target.element)
            && range_of(&self.target).ok() == Some(self.requested)
            && check_focus(&self.target).is_ok()
            && self.target.guard.keyboard_unchanged()
        {
            let _ = set_range(&self.target, self.original);
        }
    }
}

fn verify(target: &TextTarget, snapshot: &str) -> TextResult<()> {
    check_focus(target)?;
    target.guard.check()?;
    check_snapshot(snapshot, &DefaultTextHandler.read_text(target)?)?;
    target.guard.check()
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
/// `caret` is the selection that must still be there, and `then` gets the text and the caret that
/// the edit leaves. It returns `false` to be called again.
pub fn apply_native_edit(
    target: &TextTarget,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    caret: Option<CFRange>,
    map_range: impl FnOnce(CFRange) -> TextResult<CFRange>,
    mut then: impl FnMut(&str, CFRange) -> TextResult<bool> + 'static,
) -> TextResult<()> {
    target.guard.check()?;
    check_focus(target)?;
    target.guard.check()?;
    let current = DefaultTextHandler.read_text(target)?;
    let (range, text) = checked_edit(snapshot, &current, span.start..span.end, suggestion)?;
    let range = map_range(range)?;
    if range.length == 0 && text.is_empty() {
        then(snapshot, range_of(target)?)?;
        return Ok(());
    }
    // Prepare every event before touching the user's selection.
    let events = typing_chunks(&text)?
        .into_iter()
        .map(keyboard_events)
        .collect::<TextResult<Vec<_>>>()?;
    let mut selected = Selection {
        target: target.clone(),
        original: range_of(target)?,
        requested: range,
        restore: false,
    };
    // Compare the selection that is restored and awaited below, so that no move goes unseen.
    if caret.is_some_and(|caret| caret != selected.original) {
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
    check_focus(target)?;
    target.guard.check()?;
    let deadline = Instant::now() + Duration::from_millis(300);
    if range_of(target)? != selected.original {
        return Err("selection changed before edit".into());
    }
    target.guard.check()?;
    selected.restore = true;
    set_range(target, range)?;
    let caret_after = CFRange {
        location: range.location + text.encode_utf16().count() as isize,
        length: 0,
    };
    let mut then = Some(then);
    super::pending::schedule(deadline, move || {
        let target = &selected.target;
        let _timeout = limit_wait(&target.element)?;
        verify(target, &snapshot)?;
        let current = range_of(target)?;
        if current == selected.original && current != range {
            return Ok(false);
        }
        target.guard.check()?;
        let value: CFType = target
            .element
            .attribute(&AXAttribute::new(&CFString::new(kAXSelectedTextAttribute)))?;
        let actual = super::super::accessibility_text::cf_type_to_string(&value);
        verify_selection(&expected, actual.as_deref(), range, range_of(target)?)?;
        check_focus(target)?;
        target.guard.check()?;
        super::pending::check_deadline(deadline)?;
        selected.restore = false;
        // Never yield or stop between chunks once posting has begun.
        for (down, up) in &events {
            down.post_to_pid(target.pid);
            up.post_to_pid(target.pid);
        }
        let target = target.clone();
        let updated = updated.clone();
        let snapshot = snapshot.clone();
        let replacement = replacement.clone();
        let mut then = then.take().ok_or("edit already posted")?;
        super::pending::schedule(Instant::now() + Duration::from_millis(400), move || {
            let _timeout = limit_wait(&target.element)?;
            check_focus(&target)?;
            target.guard.check()?;
            let actual = DefaultTextHandler.read_text(&target)?;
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

fn keyboard_events(text: &str) -> TextResult<(CGEvent, CGEvent)> {
    let source =
        CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| "keyboard unavailable")?;
    let event = |down| -> TextResult<CGEvent> {
        let key = if text.is_empty() { 0x33 } else { 0 };
        let event = CGEvent::new_keyboard_event(source.clone(), key, down)
            .map_err(|_| "keyboard event unavailable")?;
        event.set_flags(CGEventFlags::empty());
        if !text.is_empty() {
            event.set_string(text);
        }
        Ok(event)
    };
    Ok((event(true)?, event(false)?))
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
