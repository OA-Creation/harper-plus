use super::super::{
    ax_element_attribute, focused_window_pid::frontmost_application_pid, input_source::current_id,
};
use super::{TextResult, TextTarget};
use accessibility::{attribute::AXUIElementAttributes, ui_element::AXUIElement};
use accessibility_sys::{
    AXUIElementSetMessagingTimeout, kAXErrorSuccess, kAXFocusedUIElementAttribute,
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
    unsafe extern "C" {
        fn CGEventSourceCounterForEventType(state: CGEventSourceStateID, event: CGEventType)
        -> u32;
    }
    unsafe {
        CGEventSourceCounterForEventType(CGEventSourceStateID::HIDSystemState, CGEventType::KeyDown)
    }
}

fn limit_wait(element: &AXUIElement) -> TextResult<()> {
    if unsafe { AXUIElementSetMessagingTimeout(element.as_concrete_TypeRef(), 0.05) }
        != kAXErrorSuccess
    {
        return Err("unable to bound editor response time".into());
    }
    Ok(())
}

pub fn restore_focus(target: &TextTarget) -> TextResult<()> {
    limit_wait(&target.element)?;
    let pid = target.pid;
    let app = AXUIElement::application(pid);
    limit_wait(&app)?;
    let front = frontmost_application_pid().ok_or("unknown foreground application")?;
    if front == std::process::id() as i32 {
        app.set_frontmost(true)?;
        // Chromium restores AXFocusedUIElement asynchronously after activation.
        for _ in 0..15 {
            let front = frontmost_application_pid().ok_or("unknown foreground application")?;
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

pub fn check_focus(target: &TextTarget) -> TextResult<()> {
    let app = AXUIElement::application(target.pid);
    limit_wait(&app)?;
    let element = ax_element_attribute(&app, kAXFocusedUIElementAttribute)?;
    validate_focus(
        target.pid,
        frontmost_application_pid().ok_or("unknown foreground application")?,
        element == target.element,
    )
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
