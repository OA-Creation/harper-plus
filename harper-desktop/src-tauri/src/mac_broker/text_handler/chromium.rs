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
        apply_native_edit(target, snapshot, span, suggestion, Ok)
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
pub fn apply_native_edit(
    target: &TextTarget,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    map_range: impl FnOnce(CFRange) -> TextResult<CFRange>,
) -> TextResult<()> {
    target.guard.check()?;
    check_focus(target)?;
    target.guard.check()?;
    let current = DefaultTextHandler.read_text(target)?;
    let (range, text) = checked_edit(snapshot, &current, span.start..span.end, suggestion)?;
    let range = map_range(range)?;
    if range.length == 0 && text.is_empty() {
        return Ok(());
    }
    let events = keyboard_events(&text)?;
    let mut selected = Selection {
        target: target.clone(),
        original: range_of(target)?,
        requested: range,
        restore: false,
    };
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
        events.0.post_to_pid(target.pid);
        events.1.post_to_pid(target.pid);
        let target = target.clone();
        let updated = updated.clone();
        let snapshot = snapshot.clone();
        super::pending::schedule(Instant::now() + Duration::from_millis(400), move || {
            let _timeout = limit_wait(&target.element)?;
            check_focus(&target)?;
            target.guard.check()?;
            let actual = DefaultTextHandler.read_text(&target)?;
            confirm_edit(&snapshot, &updated, &actual)
        })?;
        Ok(true)
    })
}

fn confirm_edit(before: &str, expected: &str, actual: &str) -> TextResult<bool> {
    if actual != before && actual != expected {
        return Err("unexpected editor value".into());
    }
    Ok(actual == expected)
}

fn validate_input(text: &str) -> TextResult<()> {
    if text.encode_utf16().count() > 20
        || text
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}'))
    {
        return Err("unsafe or multi-event keyboard input".into());
    }
    Ok(())
}

fn keyboard_events(text: &str) -> TextResult<(CGEvent, CGEvent)> {
    validate_input(text)?;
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
    fn waits_only_for_unchanged_text_and_never_reposts() {
        assert!(!confirm_edit("cat", "dog", "cat").unwrap());
        assert!(confirm_edit("cat", "dog", "dog").unwrap());
        assert!(confirm_edit("cat", "dog", "do").is_err());
    }

    #[test]
    fn only_one_event_including_surrogate_pairs() {
        for text in ["", "123456789012345678😃"] {
            assert!(validate_input(text).is_ok());
        }
        for text in [
            "1234567890123456789😃",
            "123456789012345678901",
            "\n",
            "\t",
            "\r",
            "\0",
            "\u{2028}",
            "\u{2029}",
        ] {
            assert!(validate_input(text).is_err());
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
