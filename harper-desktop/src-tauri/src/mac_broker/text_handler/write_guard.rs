use super::super::{
    accessibility_text::classify_element, ax_element_attribute,
    focused_window_pid::frontmost_application_pid, input_source::current_id,
};
use super::{TextResult, TextTarget};
use crate::read_gate::{Node, ReadGate};
use accessibility::{attribute::AXUIElementAttributes, ui_element::AXUIElement};
use accessibility_sys::{
    AXUIElementSetMessagingTimeout, kAXErrorSuccess, kAXFocusedUIElementAttribute,
    kAXParentAttribute,
};
use core_foundation::base::TCFType;
use core_graphics::{event::CGEventType, event_source::CGEventSourceStateID};
use objc2::MainThreadMarker;

#[derive(Clone)]
pub struct WriteGuard {
    source: String,
    keys: u32,
}

impl WriteGuard {
    pub fn capture() -> Option<Self> {
        Some(Self {
            keys: key_count(),
            source: current_id(MainThreadMarker::new()?)?,
        })
    }

    pub fn check(&self) -> TextResult<()> {
        self.validate(
            MainThreadMarker::new().and_then(current_id).as_deref(),
            key_count(),
        )
    }

    fn validate(&self, source: Option<&str>, keys: u32) -> TextResult<()> {
        if source != Some(&self.source) || self.keys != keys {
            return Err("input source or keyboard activity changed".into());
        }
        Ok(())
    }
}

// Count physical key presses even when Chromium has not yet updated AXValue.
fn key_count() -> u32 {
    event_count(CGEventType::KeyDown)
}

/// Counts physical presses of any key, including modifiers such as the Globe key, that may switch
/// the input source.
pub fn shortcut_key_count() -> u32 {
    key_count().wrapping_add(event_count(CGEventType::FlagsChanged))
}

fn event_count(event: CGEventType) -> u32 {
    unsafe extern "C" {
        fn CGEventSourceCounterForEventType(state: CGEventSourceStateID, event: CGEventType)
        -> u32;
    }
    unsafe { CGEventSourceCounterForEventType(CGEventSourceStateID::HIDSystemState, event) }
}

// AX timeouts persist on the handle. Always reset to the system default
// before normal polling resumes, including on errors and cancellation.
pub struct WriteTimeout<'a>(&'a AXUIElement);

impl Drop for WriteTimeout<'_> {
    fn drop(&mut self) {
        unsafe { AXUIElementSetMessagingTimeout(self.0.as_concrete_TypeRef(), 0.0) };
    }
}

pub fn limit_wait(element: &AXUIElement) -> TextResult<WriteTimeout<'_>> {
    if unsafe { AXUIElementSetMessagingTimeout(element.as_concrete_TypeRef(), 0.05) }
        != kAXErrorSuccess
    {
        return Err("unable to bound editor response time".into());
    }
    Ok(WriteTimeout(element))
}

pub fn focus_ready(target: &TextTarget, activate: bool) -> TextResult<bool> {
    let pid = target.pid;
    let app = AXUIElement::application(pid);
    let _timeout = limit_wait(&app)?;
    let front = frontmost_application_pid().ok_or("unknown foreground application")?;
    if front == std::process::id() as i32 {
        if activate {
            app.set_frontmost(true)?;
        }
        return Ok(false);
    }
    if front != pid {
        return Err("foreground application changed".into());
    }
    let Ok(element) = ax_element_attribute(&app, kAXFocusedUIElementAttribute) else {
        return Ok(false);
    };
    check_editor(target, &app, element)?;
    Ok(true)
}

pub fn check_focus(target: &TextTarget) -> TextResult<()> {
    // The same element can turn into a password field. Ask before looking up the focus: these calls
    // can be slow, and a focus that moves meanwhile must still be seen before keys are posted.
    // `WriteGuard` checks the input source.
    let gate = ReadGate::new(&|| true, &|| 0);
    if classify_element(&gate, &target.element) != Node::Editor {
        return Err("not a readable text field".into());
    }
    let app = AXUIElement::application(target.pid);
    let _timeout = limit_wait(&app)?;
    let element = ax_element_attribute(&app, kAXFocusedUIElementAttribute)?;
    check_editor(target, &app, element)
}

fn check_editor(target: &TextTarget, app: &AXUIElement, focused: AXUIElement) -> TextResult<()> {
    // A Chromium editable can live inside a focused wrapper. Never accept a
    // newly focused wrapper, an unrelated sibling or an application-wide root.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
    let matches = focused == target.element
        || (focused != *app
            && focused == target.focused
            && has_ancestor(target.element.clone(), &focused, |node| {
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                let _timeout = if node == &target.element {
                    None
                } else {
                    Some(limit_wait(node).ok()?)
                };
                ax_element_attribute(node, kAXParentAttribute).ok()
            })
            && ax_element_attribute(app, kAXFocusedUIElementAttribute)? == focused);
    validate_focus(
        target.pid,
        frontmost_application_pid().ok_or("unknown foreground application")?,
        matches,
    )
}

fn has_ancestor<T: PartialEq>(mut node: T, root: &T, parent: impl Fn(&T) -> Option<T>) -> bool {
    for _ in 0..16 {
        let Some(next) = parent(&node) else {
            return false;
        };
        if &next == root {
            return true;
        }
        node = next;
    }
    false
}

fn validate_focus(pid: i32, front: i32, same_element: bool) -> TextResult<()> {
    if pid != front || !same_element {
        return Err("editor focus changed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chromium_editor_must_still_descend_from_the_focused_wrapper() {
        let parent = |node: &u8| match node {
            3 => Some(2),
            2 => Some(1),
            _ => None,
        };
        assert!(has_ancestor(3, &1, parent));
        assert!(!has_ancestor(3, &4, parent));
        assert!(!has_ancestor(3, &1, |_| None));
        assert!(!has_ancestor(3, &1, |node| Some(*node)));
    }

    #[test]
    fn rejects_focus_move_with_unchanged_text() {
        assert!(validate_focus(1, 2, true).is_err());
        assert!(validate_focus(1, 1, false).is_err());
        assert!(validate_focus(1, 1, true).is_ok());
    }

    #[test]
    fn delayed_ax_value_cannot_mask_typing_or_source_switch() {
        let guard = WriteGuard {
            source: "ABC".into(),
            keys: 7,
        };
        assert!(guard.validate(Some("ABC"), 7).is_ok());
        assert!(guard.validate(Some("ABC"), 8).is_err());
        assert!(guard.validate(None, 7).is_err());
        assert!(guard.validate(Some("other"), 7).is_err());
    }
}
