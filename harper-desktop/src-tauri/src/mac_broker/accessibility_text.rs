use super::text_handler::{
    TextHandler, TextTarget, char_on_cursor_line, cursor_offset, utf16_range,
};
use accessibility::ui_element::AXUIElement;
use accessibility::{
    Error, TreeVisitor, TreeWalker, TreeWalkerFlow,
    attribute::{AXAttribute, AXUIElementAttributes},
};
use accessibility_sys::{
    AXUIElementCopyParameterizedAttributeValue, AXValueCreate, AXValueGetType, AXValueGetValue,
    AXValueRef, kAXBoundsForRangeParameterizedAttribute, kAXErrorAttributeUnsupported,
    kAXErrorIllegalArgument, kAXErrorNoValue, kAXErrorParameterizedAttributeUnsupported,
    kAXErrorSuccess, kAXValueTypeCFRange, kAXValueTypeCGRect,
};
use core::{ffi::c_void, mem::MaybeUninit};
use core_foundation::base::{CFRange, CFType, TCFType};
use core_foundation::string::CFString;
use objc2_foundation::NSRect;
use std::sync::Arc;
use std::{
    cell::{Cell, OnceCell, RefCell},
    ptr,
};

use crate::os_broker::LintCallback;
use crate::read_gate::{Attribute, Closed, Node, ReadGate, classify};
use crate::rect::{ActionableLint, Rect};

/// Outcome of asking macOS for the bounds of a text range.
pub enum TextRangeBoundsProbe {
    Success(Rect),
    Unavailable,
    InvalidRangeValue,
    AxError(i32),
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
    gate: &'a ReadGate<'a>,
    wants_cursor: &'a dyn Fn(&str) -> bool,
    cursor: RefCell<Option<CursorLine>>,
}

/// The text cursor of the editor that was read.
pub struct CursorLine {
    pub text: String,
    /// In characters.
    pub offset: usize,
    /// A character on the line of the cursor.
    pub line: Rect,
    pub target: TextTarget,
}

impl TreeVisitor for RectCollector<'_> {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        match classify_element(self.gate, element) {
            Node::Editor => {}
            Node::StaticText | Node::Container => return TreeWalkerFlow::Continue,
            Node::Protected => return TreeWalkerFlow::SkipSubtree,
            Node::Closed => return TreeWalkerFlow::Exit,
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
        let Some(text) = self.gate.read(|| self.handler.read_text(&target)) else {
            return TreeWalkerFlow::Exit;
        };
        let Ok(string) = text else {
            self.read_failed.set(true);
            return TreeWalkerFlow::Continue;
        };
        if (self.changed_editor.borrow_mut())(element) {
            self.read_failed.set(false);
            return TreeWalkerFlow::Exit;
        }
        self.read_failed.set(false);

        let mut rects = self.rects.borrow_mut();
        let organized_lints = (self.lint_text.borrow_mut())(&self.bundle_id, &string);

        let static_texts = OnceCell::new();
        let source_text: Arc<str> = string.as_str().into();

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
                        self.gate,
                        &static_texts,
                    )
                {
                    let target = target.clone();
                    let suggestion_source_text = source_text.clone();
                    let span = lint.span;
                    let handler = self.handler.clone();
                    let fix_all_target = target.clone();
                    let fix_all_source_text = source_text.clone();
                    let fix_all_handler = handler.clone();

                    rects.push(
                        ActionableLint::new(
                            rect,
                            rule_name.clone(),
                            lint,
                            source_text.clone(),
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
                        )
                        .with_fix_all(move |edits| {
                            super::text_handler::schedule_write(fix_all_target, move |target| {
                                fix_all_handler.write_fixes(target, &fix_all_source_text, edits)
                            });
                        }),
                    );
                }
            }
        }

        if (self.wants_cursor)(&self.bundle_id) {
            let cursor = self.cursor_line(target, string, &static_texts);
            *self.cursor.borrow_mut() = cursor;
        }

        // Chromium can focus a wrapper. Lint its first readable editor
        // only. Static text runs are still traversed for range geometry.
        TreeWalkerFlow::Exit
    }
    fn exit_element(&self, _element: &AXUIElement) {}
}

impl<'a> RectCollector<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        focused: &'a AXUIElement,
        lint_text: &'a mut LintCallback,
        pid: i32,
        bundle_id: Arc<str>,
        handler: Arc<dyn TextHandler>,
        changed_editor: &'a mut dyn FnMut(&AXUIElement) -> bool,
        gate: &'a ReadGate<'a>,
        wants_cursor: &'a dyn Fn(&str) -> bool,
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
            gate,
            wants_cursor,
            cursor: RefCell::new(None),
        }
    }

    fn cursor_line(
        &self,
        target: TextTarget,
        text: String,
        static_texts: &OnceCell<StaticTexts>,
    ) -> Option<CursorLine> {
        let offset = cursor_offset(&target, &text, self.gate)?;
        let line = element_rect_for_text_range_with_fallback(
            &target.element,
            &text,
            char_on_cursor_line(&text, offset)?,
            1,
            self.gate,
            static_texts,
        )?;
        Some(CursorLine {
            text,
            offset,
            line,
            target,
        })
    }

    /// The cursor, unless the gate closed during the read.
    pub fn take_cursor(&self) -> Option<CursorLine> {
        let cursor = self.cursor.take();
        self.gate.is_open().then_some(cursor)?
    }

    pub fn unwrap_rects(self) -> Option<Vec<ActionableLint>> {
        match self.gate.check() {
            Some(Closed::NotAllowed) => return Some(Vec::new()),
            Some(Closed::KeyPressed) => return None,
            None => {}
        }
        let rects = self.rects.into_inner();

        if rects.is_empty() && (self.expected_rect_count.get() > 0 || self.read_failed.get()) {
            None
        } else {
            Some(rects)
        }
    }
}

/// Decides what a walk may do with an element, without reading its text.
pub fn classify_element(gate: &ReadGate<'_>, element: &AXUIElement) -> Node {
    classify(
        gate,
        || string_attribute(element, &AXAttribute::role()),
        || string_attribute(element, &AXAttribute::subrole()),
    )
}

fn string_attribute(element: &AXUIElement, name: &AXAttribute<CFString>) -> Attribute {
    match element.attribute(name) {
        Ok(value) => Attribute::Value(value.to_string()),
        // Ordinary fields, such as the TextEdit editor, answer that they have no subrole.
        Err(Error::Ax(error))
            if error == kAXErrorNoValue || error == kAXErrorAttributeUnsupported =>
        {
            Attribute::Absent
        }
        Err(_) => Attribute::Unknown,
    }
}

/// Collects `AXStaticText` descendants with their string values.
///
/// Chromium-based apps (e.g. Slack) report degenerate `AXBoundsForRange`
/// rects on the editable `AXTextArea` wrapper but expose usable bounds on the
/// `AXStaticText` leaf nodes inside it.
struct StaticTextCollector<'a> {
    gate: &'a ReadGate<'a>,
    texts: RefCell<Vec<(AXUIElement, String)>>,
}

/// Elements with their text and where it starts in the text of the editor, in characters.
pub type StaticTexts = Vec<(AXUIElement, String, usize)>;

fn static_texts(element: &AXUIElement, full_text: &str, gate: &ReadGate<'_>) -> StaticTexts {
    let collector = StaticTextCollector {
        gate,
        texts: RefCell::default(),
    };
    TreeWalker::new().walk(element, &collector);
    with_starts(full_text, collector.texts.into_inner())
}

/// Locates each text within the parent value, starting at the end of the previous one, to absorb
/// any separators the parent inserts between children. Leaves out a text that is not there.
fn with_starts<T>(full_text: &str, texts: Vec<(T, String)>) -> Vec<(T, String, usize)> {
    let full_chars: Vec<char> = full_text.chars().collect();
    let mut cursor = 0usize;
    texts
        .into_iter()
        .filter_map(|(child, text)| {
            let chars: Vec<char> = text.chars().collect();
            let start = find_char_subslice(&full_chars, &chars, cursor)?;
            cursor = start + chars.len();
            Some((child, text, start))
        })
        .collect()
}

impl TreeVisitor for StaticTextCollector<'_> {
    fn enter_element(&self, element: &AXUIElement) -> TreeWalkerFlow {
        match classify_element(self.gate, element) {
            Node::StaticText => {}
            Node::Editor | Node::Container => return TreeWalkerFlow::Continue,
            Node::Protected => return TreeWalkerFlow::SkipSubtree,
            Node::Closed => return TreeWalkerFlow::Exit,
        }
        if let Some(Ok(value)) = self.gate.read(|| element.value())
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
///
/// `texts` keeps the descendants of `element`, so that they are read once for all its lints.
pub fn element_rect_for_text_range_with_fallback(
    element: &AXUIElement,
    full_text: &str,
    start_index: usize,
    length: usize,
    gate: &ReadGate<'_>,
    texts: &OnceCell<StaticTexts>,
) -> Option<Rect> {
    if !gate.is_open() {
        return None;
    }
    let end = start_index.checked_add(length)?;
    let range = utf16_range(full_text, start_index..end)?;
    if let Ok(Some(rect)) = element_rect_for_text_range(element, range.location, range.length) {
        return Some(rect);
    }

    let texts = texts.get_or_init(|| static_texts(element, full_text, gate));
    if !gate.is_open() {
        return None;
    }

    for (child, child_text, child_start) in texts {
        let child_start = *child_start;
        if start_index >= child_start
            && end - child_start <= child_text.chars().count()
            && let Some(range) =
                utf16_range(child_text, start_index - child_start..end - child_start)
        {
            if let Ok(Some(rect)) = element_rect_for_text_range(child, range.location, range.length)
            {
                return Some(rect);
            }
            // Dia can report a frame for a text run but no bounds for its words.
            if let Some(rect) = super::estimated_bounds::estimated_rect(
                child,
                child_text,
                start_index - child_start..end - child_start,
            ) {
                return Some(rect);
            }
        }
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
    fn repeated_child_texts_are_located_in_order() {
        let texts = ["two", "é two", "gone", "two"].map(|text| ((), text.to_owned()));
        let starts: Vec<_> = with_starts("two\né two\ntwo", texts.into())
            .into_iter()
            .map(|(_, _, start)| start)
            .collect();
        assert_eq!(starts, [0, 4, 10]);
    }

    #[test]
    fn text_metrics_require_non_zero_geometry() {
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
}
