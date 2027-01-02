use super::super::accessibility_text::cf_type_to_string;
use super::write_guard::{check_focus, focus_ready, limit_wait};
use super::{TextResult, TextTarget};
use crate::write_back::{CFRange, Editor};
use accessibility::attribute::{AXAttribute, AXUIElementAttributes};
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, AXValueGetTypeID, AXValueGetValue,
    AXValueRef, kAXErrorSuccess, kAXSelectedTextAttribute, kAXSelectedTextRangeAttribute,
    kAXStringForRangeParameterizedAttribute, kAXValueTypeCFRange,
};
use core_foundation::{
    base::{CFType, TCFType},
    string::CFString,
};
use core_graphics::{
    event::{CGEvent, CGEventFlags},
    event_source::{CGEventSource, CGEventSourceStateID},
};
use std::ptr;

impl Editor for TextTarget {
    type Events = (CGEvent, CGEvent);

    fn check_guard(&self) -> TextResult<()> {
        self.guard.check()
    }

    fn check_focus(&self) -> TextResult<()> {
        check_focus(self)
    }

    fn focus_ready(&self, activate: bool) -> TextResult<bool> {
        focus_ready(self, activate)
    }

    fn limit_wait(&self) -> TextResult<impl Sized + '_> {
        limit_wait(&self.element)
    }

    fn read_text(&self) -> TextResult<String> {
        cf_type_to_string(&self.element.value()?).ok_or_else(|| "editor value is not text".into())
    }

    fn replace_text(&self, text: &str) -> TextResult<()> {
        self.element.set_value(CFString::new(text).as_CFType())?;
        Ok(())
    }

    fn replace_selected_text(&self, text: &str) -> TextResult<()> {
        let selected = AXAttribute::new(&CFString::new(kAXSelectedTextAttribute));
        self.element
            .set_attribute(&selected, CFString::new(text).as_CFType())?;
        Ok(())
    }

    fn selected_range(&self) -> TextResult<CFRange> {
        let selected = self
            .element
            .attribute(&AXAttribute::<CFType>::new(&CFString::new(
                kAXSelectedTextRangeAttribute,
            )))?;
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

    fn set_selected_range(&self, range: CFRange) -> TextResult<()> {
        let value = range_value(range).ok_or("invalid selection")?;
        let selection = AXAttribute::new(&CFString::new(kAXSelectedTextRangeAttribute));
        self.element.set_attribute(&selection, value)?;
        Ok(())
    }

    fn selected_text(&self) -> TextResult<Option<String>> {
        let value: CFType = self
            .element
            .attribute(&AXAttribute::new(&CFString::new(kAXSelectedTextAttribute)))?;
        Ok(cf_type_to_string(&value))
    }

    fn string_for_range(&self, range: CFRange) -> Option<String> {
        let parameter = range_value(range)?;
        let mut result = ptr::null();
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                self.element.as_concrete_TypeRef(),
                CFString::new(kAXStringForRangeParameterizedAttribute).as_concrete_TypeRef(),
                parameter.as_CFTypeRef(),
                &mut result,
            )
        };
        if status != kAXErrorSuccess || result.is_null() {
            return None;
        }
        cf_type_to_string(&unsafe { CFType::wrap_under_create_rule(result) })
    }

    fn typing_events(text: &str) -> TextResult<Self::Events> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .map_err(|_| "keyboard unavailable")?;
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

    fn post(&self, (down, up): &Self::Events) {
        down.post_to_pid(self.pid);
        up.post_to_pid(self.pid);
    }
}

fn range_value(range: CFRange) -> Option<CFType> {
    let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw.cast()) })
}
