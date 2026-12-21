//! Chromium accepts AX selections but can ignore AX text writes. Use native
//! input for the selected range, following harperSwift 12ad90cb and f50c26c5.
use super::super::{ax_element_attribute, focused_window_pid::focused_window_pid};
use super::selection::{check_snapshot, checked_edit};
use super::{DefaultTextHandler, TextHandler, TextResult, TextTarget};
use accessibility::{
    attribute::{AXAttribute, AXUIElementAttributes},
    ui_element::AXUIElement,
};
use accessibility_sys::{
    AXValueCreate, AXValueGetTypeID, AXValueGetValue, AXValueRef, kAXFocusedUIElementAttribute,
    kAXSelectedTextRangeAttribute, kAXValueTypeCFRange,
};
use core_foundation::{
    base::{CFRange, CFType, TCFType},
    string::CFString,
};
use core_graphics::{
    event::{CGEvent, CGEventFlags, CGEventType},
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

// Count physical key presses even when Chromium has not yet updated AXValue.
fn key_count() -> u32 {
    unsafe extern "C" {
        fn CGEventSourceCounterForEventType(state: CGEventSourceStateID, event: CGEventType)
        -> u32;
    }
    unsafe {
        CGEventSourceCounterForEventType(CGEventSourceStateID::HIDSystemState, CGEventType::KeyDown)
    }
}

fn restore_focus(pid: i32) -> TextResult<()> {
    let app = AXUIElement::application(pid);
    let front = focused_window_pid()?;
    if front == std::process::id() as i32 {
        app.set_frontmost(true)?;
        // Chromium restores AXFocusedUIElement asynchronously after activation.
        for _ in 0..15 {
            let front = focused_window_pid()?;
            if front != std::process::id() as i32 && front != pid {
                break;
            }
            if front == pid && ax_element_attribute(&app, kAXFocusedUIElementAttribute).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    Ok(())
}

fn check_focus(target: &TextTarget) -> TextResult<()> {
    let app = AXUIElement::application(target.pid);
    if focused_window_pid()? != target.pid
        || ax_element_attribute(&app, kAXFocusedUIElementAttribute)? != target.element
    {
        return Err("editor focus changed".into());
    }
    Ok(())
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

fn wait_for_selection(
    deadline: Instant,
    mut ready: impl FnMut() -> TextResult<bool>,
) -> TextResult<()> {
    loop {
        let matched = ready()?;
        if Instant::now() >= deadline {
            return Err("selection timed out".into());
        }
        if matched {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Only Discord needs to map layout newlines to selectable text.
pub fn apply_native_edit(
    target: &TextTarget,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    map_range: impl FnOnce(CFRange) -> TextResult<CFRange>,
) -> TextResult<()> {
    let keys = key_count();
    restore_focus(target.pid)?;
    check_focus(target)?;
    let current = DefaultTextHandler.read_text(target)?;
    let (range, text) = checked_edit(snapshot, &current, span.start..span.end, suggestion)?;
    let range = map_range(range)?;
    if range.length == 0 && text.is_empty() {
        return Ok(());
    }
    let events = keyboard_events(&text)?;
    let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
    if raw.is_null() {
        return Err("invalid selection".into());
    }
    let value = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
    let selection = AXAttribute::new(&CFString::new(kAXSelectedTextRangeAttribute));
    let verify = || -> TextResult<()> {
        check_focus(target)?;
        check_snapshot(snapshot, &DefaultTextHandler.read_text(target)?)?;
        if keys != key_count() {
            return Err("user resumed typing".into());
        }
        Ok(())
    };
    verify()?;
    let deadline = Instant::now() + Duration::from_millis(300);
    target.element.set_attribute(&selection, value)?;
    wait_for_selection(deadline, || {
        verify()?;
        Ok(selected_range(&target.element, &selection)? == range)
    })?;
    for (down, up) in events {
        if keys != key_count() {
            return Err("user resumed typing".into());
        }
        down.post_to_pid(target.pid);
        up.post_to_pid(target.pid);
    }
    Ok(())
}

// One keyboard event reliably carries up to 20 UTF-16 units. Never send
// control keys that could submit a message or move focus.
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
    chunks.push(&text[start..]);
    Ok(chunks)
}

fn keyboard_events(text: &str) -> TextResult<Vec<(CGEvent, CGEvent)>> {
    let chunks = typing_chunks(text)?;
    let source =
        CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| "keyboard unavailable")?;
    chunks
        .into_iter()
        .map(|chunk| {
            let event = |down| -> TextResult<CGEvent> {
                let key = if chunk.is_empty() { 0x33 } else { 0 };
                let event = CGEvent::new_keyboard_event(source.clone(), key, down)
                    .map_err(|_| "keyboard event unavailable")?;
                event.set_flags(CGEventFlags::empty());
                if !chunk.is_empty() {
                    event.set_string(chunk);
                }
                Ok(event)
            };
            Ok((event(true)?, event(false)?))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_controls_even_after_a_full_chunk() {
        for c in ['\n', '\r', '\t', '\0', '\u{2028}', '\u{2029}'] {
            assert!(typing_chunks(&format!("{}{c}x", "x".repeat(20))).is_err());
        }
    }

    #[test]
    fn chunks_preserve_surrogate_pairs_and_empty_means_one_delete() {
        assert_eq!(typing_chunks("").unwrap(), [""]);
        assert_eq!(
            typing_chunks("1234567890123456789😃x").unwrap(),
            ["1234567890123456789", "😃x"]
        );
        assert_eq!(
            typing_chunks("123456789012345678😃").unwrap(),
            ["123456789012345678😃"]
        );
    }

    #[test]
    fn waits_for_matching_selection() {
        let mut states = [false, true].into_iter();
        wait_for_selection(Instant::now() + Duration::from_secs(1), || {
            Ok(states.next().unwrap())
        })
        .unwrap();
        assert!(states.next().is_none());
    }

    #[test]
    fn rejects_late_readback() {
        assert!(wait_for_selection(Instant::now(), || Ok(true)).is_err());
    }

    #[test]
    fn stops_on_changed_snapshot_without_retry() {
        let mut values = ["old", "edited", "old"].into_iter();
        let result = wait_for_selection(Instant::now() + Duration::from_secs(1), || {
            check_snapshot("old", values.next().unwrap())?;
            Ok(false)
        });
        assert!(result.is_err());
        assert_eq!(values.len(), 1);
    }
}
