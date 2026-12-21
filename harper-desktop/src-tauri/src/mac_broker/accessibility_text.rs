use super::text_handler::{TextHandler, TextTarget, utf16_range};
use accessibility::attribute::AXUIElementAttributes;
use accessibility::ui_element::AXUIElement;
use accessibility::{Error, TreeVisitor, TreeWalker, TreeWalkerFlow};
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, AXValueGetType, AXValueGetValue,
    AXValueRef, kAXBoundsForRangeParameterizedAttribute, kAXErrorIllegalArgument, kAXErrorNoValue,
    kAXErrorParameterizedAttributeUnsupported, kAXErrorSuccess, kAXValueTypeCFRange,
    kAXValueTypeCGRect,
};
use core::{ffi::c_void, mem::MaybeUninit};
use core_foundation::base::{CFRange, CFType, TCFType};
use core_foundation::string::CFString;
use core_foundation_sys::base::CFHash;
use objc2_foundation::NSRect;
use std::sync::Arc;
use std::{
    cell::{Cell, RefCell},
    ptr,
};

use crate::rect::{ActionableLint, Rect};

use crate::os_broker::{LintCallback, LintRequest};

/// Outcome of asking macOS for the bounds of a text range.
pub enum TextRangeBoundsProbe {
    Success(Rect),
    Unavailable,
    InvalidRangeValue,
    AxError(i32),
}

impl TextRangeBoundsProbe {
    /// Returns true only when the probe produced non-zero text geometry.
    pub fn has_usable_text_metrics(self) -> bool {
        matches!(self, Self::Success(_))
    }
}

/// Converts a Core Foundation value to a Rust string when it is a `CFString`.
pub fn cf_type_to_string(value: &CFType) -> Option<String> {
    value
        .instance_of::<CFString>()
        .then(|| unsafe { CFString::wrap_under_get_rule(value.as_CFTypeRef() as _) }.to_string())
}

/// Probes `AXBoundsForRange` for a specific text range on an element.
pub fn probe_element_rect_for_text_range(
    element: &AXUIElement,
    start_index: isize,
    length: isize,
) -> TextRangeBoundsProbe {
    let range = CFRange {
        location: start_index,
        length,
    };

    let range_value_ref = unsafe {
        AXValueCreate(
            kAXValueTypeCFRange,
            &range as *const CFRange as *const c_void,
        )
    };

    if range_value_ref.is_null() {
        return TextRangeBoundsProbe::InvalidRangeValue;
    }

    let range_value = unsafe { CFType::wrap_under_create_rule(range_value_ref as _) };
    let attr = CFString::new(kAXBoundsForRangeParameterizedAttribute);
    let mut value = ptr::null();

    let error = unsafe {
        AXUIElementCopyParameterizedAttributeValue(
            element.as_concrete_TypeRef(),
            attr.as_concrete_TypeRef(),
            range_value.as_CFTypeRef(),
            &mut value,
        )
    };

    if error == kAXErrorNoValue || error == kAXErrorParameterizedAttributeUnsupported {
        return TextRangeBoundsProbe::Unavailable;
    }

    if error != kAXErrorSuccess {
        return TextRangeBoundsProbe::AxError(error);
    }

    if value.is_null() {
        return TextRangeBoundsProbe::Unavailable;
    }

    let value = unsafe { CFType::wrap_under_create_rule(value) };
    decode_rect(&value)
}

pub fn decode_rect(value: &CFType) -> TextRangeBoundsProbe {
    if value.type_of() != unsafe { accessibility_sys::AXValueGetTypeID() } {
        return TextRangeBoundsProbe::Unavailable;
    }
    let ax_value = value.as_CFTypeRef() as AXValueRef;
    let value_type = unsafe { AXValueGetType(ax_value) };

    if value_type != kAXValueTypeCGRect {
        return TextRangeBoundsProbe::Unavailable;
    }

    let mut rect = MaybeUninit::<NSRect>::uninit();

    let ok = unsafe {
        AXValueGetValue(
            ax_value,
            kAXValueTypeCGRect,
            rect.as_mut_ptr() as *mut c_void,
        )
    };

    if !ok {
        return TextRangeBoundsProbe::Unavailable;
    }

    let rect = unsafe { rect.assume_init() };

    let rect = Rect {
        x: rect.origin.x,
        y: rect.origin.y,
        width: rect.size.width,
        height: rect.size.height,
    };

    if rect_has_usable_text_metrics(rect) {
        TextRangeBoundsProbe::Success(rect)
    } else {
        TextRangeBoundsProbe::Unavailable
    }
}

/// Returns whether a text rectangle has enough geometry to render a highlight.
fn rect_has_usable_text_metrics(rect: Rect) -> bool {
    rect.width > 0.0 && rect.height > 0.0
}

/// Collects lint rectangles while walking supported text elements in an AX tree.
pub struct RectCollector<'a> {
    focused: &'a AXUIElement,
    rects: RefCell<Vec<ActionableLint>>,
    pid: i32,
    bundle_id: Arc<str>,
    handler: Arc<dyn TextHandler>,
    changed_editor: RefCell<&'a mut dyn FnMut(&AXUIElement) -> bool>,
    expected_rect_count: Cell<usize>,
    read_failed: Cell<bool>,
    lint_text: RefCell<&'a mut LintCallback<'a>>,
    input_source_allowed: &'a dyn Fn() -> bool,
}

impl TreeVisitor for RectCollector<'_> {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        if !(self.input_source_allowed)() {
            (self.lint_text.borrow_mut())(LintRequest::Cancel);
            return TreeWalkerFlow::Exit;
        }
        if !is_supported_text_element(element) {
            return TreeWalkerFlow::Continue;
        }

        let Some(guard) = super::text_handler::WriteGuard::capture() else {
            return TreeWalkerFlow::Continue;
        };
        let target = TextTarget {
            focused: self.focused.clone(),
            guard,
            pid: self.pid,
            bundle_id: self.bundle_id.clone(),
            element: element.clone(),
        };
        if !(self.input_source_allowed)() {
            (self.lint_text.borrow_mut())(LintRequest::Cancel);
            return TreeWalkerFlow::Exit;
        }
        let Ok(string) = self.handler.read_text(&target) else {
            self.read_failed.set(true);
            return TreeWalkerFlow::Continue;
        };
        if !(self.input_source_allowed)() {
            (self.lint_text.borrow_mut())(LintRequest::Cancel);
            return TreeWalkerFlow::Exit;
        }
        if (self.changed_editor.borrow_mut())(element) {
            self.read_failed.set(false);
            return TreeWalkerFlow::Exit;
        }
        self.read_failed.set(false);

        let mut rects = self.rects.borrow_mut();
        let target_id = target_id(element);
        let organized_lints = (self.lint_text.borrow_mut())(LintRequest::Check {
            app_id: &self.bundle_id,
            target_id,
            text: &string,
        });

        for (rule_name, lints) in organized_lints {
            for lint in lints {
                self.expected_rect_count
                    .set(self.expected_rect_count.get() + 1);

                if let Some(length) = lint.span.end.checked_sub(lint.span.start)
                    && let Some(rect) = element_rect_for_text_range_with_fallback(
                        element,
                        &string,
                        lint.span.start,
                        length,
                    )
                {
                    let target = target.clone();
                    let source_text = string.clone();
                    let suggestion_source_text = string.clone();
                    let span = lint.span;
                    let handler = self.handler.clone();

                    rects.push(ActionableLint::new(
                        rect,
                        rule_name.clone(),
                        lint,
                        source_text,
                        move |suggestion| {
                            super::text_handler::schedule_write(target, move |target| {
                                handler.write_text(
                                    target,
                                    &suggestion_source_text,
                                    span,
                                    &suggestion,
                                )
                            });
                        },
                    ));
                }
            }
        }

        // Chromium can focus a wrapper. Lint its first readable editor
        // only. Static text runs are still traversed for range geometry.
        TreeWalkerFlow::Exit
    }
    fn exit_element(&self, _element: &AXUIElement) {}
}

fn target_id(element: &AXUIElement) -> usize {
    // AX wrappers are recreated during every accessibility poll. CFHash is stable for
    // equal AXUIElements, whereas the wrapper pointer is only stable for one fetch.
    unsafe { CFHash(element.as_CFTypeRef()) }
}

impl<'a> RectCollector<'a> {
    pub fn new(
        focused: &'a AXUIElement,
        lint_text: &'a mut LintCallback<'a>,
        pid: i32,
        bundle_id: Arc<str>,
        handler: Arc<dyn TextHandler>,
        changed_editor: &'a mut dyn FnMut(&AXUIElement) -> bool,
        input_source_allowed: &'a dyn Fn() -> bool,
    ) -> Self {
        Self {
            focused,
            pid,
            bundle_id,
            handler,
            rects: RefCell::new(Vec::new()),
            changed_editor: RefCell::new(changed_editor),
            expected_rect_count: Cell::new(0),
            read_failed: Cell::new(false),
            lint_text: RefCell::new(lint_text),
            input_source_allowed,
        }
    }

    pub fn unwrap_rects(self) -> Option<Vec<ActionableLint>> {
        let rects = self.rects.into_inner();

        if rects.is_empty() && (self.expected_rect_count.get() > 0 || self.read_failed.get()) {
            None
        } else {
            Some(rects)
        }
    }
}

/// Returns whether an accessibility element has a text role Harper can lint.
pub fn is_supported_text_element(el: &AXUIElement) -> bool {
    if let Ok(role) = el.role() {
        return is_supported_text_role(&role.to_string());
    }

    false
}

/// Returns whether an AX role represents editable text supported by the highlighter.
fn is_supported_text_role(role: &str) -> bool {
    matches!(role, "AXTextArea" | "AXTextField")
}

/// Collects `AXStaticText` descendants with their string values.
///
/// Chromium-based apps (e.g. Slack) report degenerate `AXBoundsForRange`
/// rects on the editable `AXTextArea` wrapper but expose usable bounds on the
/// `AXStaticText` leaf nodes inside it.
struct StaticTextCollector {
    texts: RefCell<Vec<(AXUIElement, String)>>,
}

impl StaticTextCollector {
    fn new() -> Self {
        Self {
            texts: RefCell::new(Vec::new()),
        }
    }

    fn into_texts(self) -> Vec<(AXUIElement, String)> {
        self.texts.into_inner()
    }
}

impl TreeVisitor for StaticTextCollector {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        if let Ok(role) = element.role()
            && role == "AXStaticText"
            && let Ok(value) = element.value()
            && let Some(string) = cf_type_to_string(&value)
            && !string.is_empty()
        {
            self.texts.borrow_mut().push((element.clone(), string));
        }

        TreeWalkerFlow::Continue
    }

    fn exit_element(&self, _element: &AXUIElement) {}
}

/// Finds `needle` within `haystack` starting at char offset `from`.
fn find_char_subslice(haystack: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }

    let end = haystack.len() - needle.len();
    (from..=end).find(|&i| haystack[i..i + needle.len()] == *needle)
}

/// Resolves text-range bounds, falling back to `AXStaticText` descendants
/// when the element itself reports unusable bounds (Chromium-based apps).
pub fn element_rect_for_text_range_with_fallback(
    element: &AXUIElement,
    full_text: &str,
    start_index: usize,
    length: usize,
) -> Option<Rect> {
    let end = start_index.checked_add(length)?;
    let range = utf16_range(full_text, start_index..end)?;
    if let Ok(Some(rect)) = element_rect_for_text_range(element, range.location, range.length) {
        return Some(rect);
    }

    let walker = TreeWalker::new();
    let collector = StaticTextCollector::new();
    walker.walk(element, &collector);

    let full_chars: Vec<char> = full_text.chars().collect();
    let mut cursor = 0usize;

    for (child, child_text) in collector.into_texts() {
        let child_chars: Vec<char> = child_text.chars().collect();
        // Locate this child's text within the parent value, starting at the
        // cursor, to absorb any separators the parent inserts between children.
        let Some(child_start) = find_char_subslice(&full_chars, &child_chars, cursor) else {
            continue;
        };
        let child_end = child_start + child_chars.len();

        if start_index >= child_start
            && end <= child_end
            && let Some(range) =
                utf16_range(&child_text, start_index - child_start..end - child_start)
        {
            if let Ok(Some(rect)) =
                element_rect_for_text_range(&child, range.location, range.length)
            {
                return Some(rect);
            }
            // Dia can report a frame for a text run but no bounds for its words.
            if let Some(rect) = super::estimated_bounds::estimated_rect(
                &child,
                &child_text,
                start_index - child_start..end - child_start,
            ) {
                return Some(rect);
            }
        }

        cursor = child_end;
    }

    None
}

fn element_rect_for_text_range(
    element: &AXUIElement,
    start_index: isize,
    length: isize,
) -> Result<Option<Rect>, Error> {
    match probe_element_rect_for_text_range(element, start_index, length) {
        TextRangeBoundsProbe::Success(rect) => Ok(Some(rect)),
        TextRangeBoundsProbe::InvalidRangeValue => Err(Error::Ax(kAXErrorIllegalArgument)),
        TextRangeBoundsProbe::AxError(error) => Err(Error::Ax(error)),
        TextRangeBoundsProbe::Unavailable => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rect::Rect;

    #[test]
    fn supported_text_roles_include_text_area_and_text_field() {
        assert!(is_supported_text_role("AXTextArea"));
        assert!(is_supported_text_role("AXTextField"));
    }

    #[test]
    fn supported_text_roles_reject_unrelated_roles() {
        assert!(!is_supported_text_role("AXButton"));
        assert!(!is_supported_text_role("AXStaticText"));
        assert!(!is_supported_text_role(""));
    }

    #[test]
    fn finds_char_subslice_respecting_offset() {
        let haystack: Vec<char> = "one\ntwo two".chars().collect();
        let needle: Vec<char> = "two".chars().collect();

        assert_eq!(find_char_subslice(&haystack, &needle, 0), Some(4));
        assert_eq!(find_char_subslice(&haystack, &needle, 5), Some(8));
        assert_eq!(find_char_subslice(&haystack, &needle, 9), None);
        assert_eq!(find_char_subslice(&haystack, &[], 0), None);
        assert_eq!(find_char_subslice(&[], &needle, 0), None);
    }

    #[test]
    fn text_range_bounds_probe_requires_non_zero_geometry() {
        let usable = TextRangeBoundsProbe::Success(Rect {
            x: 10.0,
            y: 20.0,
            width: 1.0,
            height: 12.0,
        });
        let unavailable = TextRangeBoundsProbe::Unavailable;

        assert!(usable.has_usable_text_metrics());
        assert!(!unavailable.has_usable_text_metrics());
        assert!(rect_has_usable_text_metrics(Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        }));
        assert!(!rect_has_usable_text_metrics(Rect {
            x: 0.0,
            y: 0.0,
            width: 0.0,
            height: 1.0,
        }));
    }

    #[test]
    fn separately_wrapped_application_elements_have_the_same_target_id() {
        let first = AXUIElement::application(std::process::id() as i32);
        let second = AXUIElement::application(std::process::id() as i32);

        assert_ne!(
            unsafe {
                core_foundation_sys::base::CFEqual(first.as_CFTypeRef(), second.as_CFTypeRef())
            },
            0
        );
        assert_eq!(target_id(&first), target_id(&second));
    }
}
