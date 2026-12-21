use super::super::accessibility_text::cf_type_to_string;
use super::chromium::apply_native_edit;
use super::{DefaultTextHandler, TextHandler, TextResult, TextTarget};
use accessibility::ui_element::AXUIElement;
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, kAXErrorSuccess, kAXValueTypeCFRange,
};
use core_foundation::{
    base::{CFRange, CFType, TCFType},
    string::CFString,
};
use harper_core::{Span, linting::Suggestion};
use std::ptr;
/// Reads Discord's AX text but commits edits through native input to update its draft model.
pub struct DiscordTextHandler;
impl TextHandler for DiscordTextHandler {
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
        apply_native_edit(target, snapshot, span, suggestion, |mut range| {
            let element = &target.element;
            let start = if matches!(suggestion, Suggestion::InsertAfter(_)) {
                span.end
            } else {
                span.start
            };
            let prefix = |n| snapshot.chars().take(n).collect::<String>();
            let location =
                discord_prefix_offset(element, &prefix(start)).ok_or("unmapped selection start")?;
            let end = discord_prefix_offset(element, &prefix(span.end))
                .ok_or("unmapped selection end")?;
            if end - location != range.length {
                return Err("non-text content inside edit".into());
            }
            range.location = location;
            Ok(range)
        })
    }
}

/// Discord may expose layout newlines around inline emoji in AXValue but omit them
/// from selectable text. Confirm the entire prefix against AXStringForRange before
/// using either coordinate system; do not guess when neither representation matches.
fn discord_prefix_offset(element: &AXUIElement, prefix: &str) -> Option<isize> {
    for candidate in [prefix.to_owned(), prefix.replace('\n', "")] {
        let length = candidate.encode_utf16().count() as isize;
        if length == 0 {
            return Some(0);
        }
        let range = CFRange {
            location: 0,
            length,
        };
        let raw = unsafe { AXValueCreate(kAXValueTypeCFRange, (&range as *const CFRange).cast()) };
        if raw.is_null() {
            return None;
        }
        let parameter = unsafe { CFType::wrap_under_create_rule(raw.cast()) };
        let mut result = ptr::null();
        let status = unsafe {
            AXUIElementCopyParameterizedAttributeValue(
                element.as_concrete_TypeRef(),
                CFString::new(accessibility_sys::kAXStringForRangeParameterizedAttribute)
                    .as_concrete_TypeRef(),
                parameter.as_CFTypeRef(),
                &mut result,
            )
        };
        if status == kAXErrorSuccess && !result.is_null() {
            let text = unsafe { CFType::wrap_under_create_rule(result) };
            if cf_type_to_string(&text).as_deref() == Some(&candidate) {
                return Some(length);
            }
        }
        if !prefix.contains('\n') {
            break;
        }
    }
    None
}
