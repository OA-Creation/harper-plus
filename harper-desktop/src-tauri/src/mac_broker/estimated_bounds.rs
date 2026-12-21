//! Single-line fallback for Chromium text runs, based on harperSwift cbb57daf.
use super::accessibility_text::{TextRangeBoundsProbe, decode_rect};
use crate::rect::Rect;
use accessibility::{attribute::AXAttribute, ui_element::AXUIElement};
use core_foundation::string::CFString;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSFont, NSFontAttributeName, NSStringDrawing};
use objc2_foundation::{NSDictionary, NSString};
use std::ops::Range;

const FONT_SIZE: f64 = 16.0;

pub fn estimated_rect(element: &AXUIElement, text: &str, span: Range<usize>) -> Option<Rect> {
    let value = element
        .attribute(&AXAttribute::new(&CFString::new("AXFrame")))
        .ok()?;
    let TextRangeBoundsProbe::Success(frame) = decode_rect(&value) else {
        return None;
    };
    let font = NSFont::systemFontOfSize(FONT_SIZE);
    let attrs =
        NSDictionary::from_slices(&[unsafe { NSFontAttributeName }], &[&*font as &AnyObject]);
    estimate(frame, text, span, |s| {
        // NSFontAttributeName takes an NSFont value.
        unsafe { NSString::from_str(s).sizeWithAttributes(Some(&attrs)).width }
    })
}

fn estimate(
    frame: Rect,
    text: &str,
    span: Range<usize>,
    width: impl Fn(&str) -> f64,
) -> Option<Rect> {
    if span.is_empty() || text.contains(['\r', '\n', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let mut offsets = text.char_indices().map(|(i, _)| i).chain([text.len()]);
    let start = offsets.nth(span.start)?;
    let end = offsets.nth(span.len() - 1)?;
    let scale = frame.width / width(text);
    // Wrapped runs occupy several line heights but only one column width.
    if !scale.is_finite()
        || scale <= 0.0
        || frame.height <= 0.0
        || frame.height > 2.0 * FONT_SIZE * scale
    {
        return None;
    }
    let left = width(&text[..start]) * scale;
    let right = (width(&text[..end]) * scale).min(frame.width);
    (left >= 0.0 && right > left)
        .then(|| Rect::new(frame.x + left, frame.y, right - left, frame.height))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: Rect = Rect {
        x: 5.0,
        y: 10.0,
        width: 80.0,
        height: 18.0,
    };

    fn width(s: &str) -> f64 {
        s.chars()
            .map(|c| match c {
                'i' => 4.0,
                'W' => 12.0,
                _ => 8.0,
            })
            .sum()
    }

    #[test]
    fn scales_proportional_widths_and_counts_characters() {
        assert_eq!(
            estimate(RUN, "i🦀WWi", 1..2, width),
            Some(Rect::new(13.0, 10.0, 16.0, 18.0))
        );
        assert_eq!(
            estimate(RUN, "i🦀WWi", 2..5, width),
            Some(Rect::new(29.0, 10.0, 56.0, 18.0))
        );
        assert_eq!(estimate(RUN, "i🦀WWi", 0..5, width), Some(RUN));
    }

    #[test]
    fn avoids_wrapped_runs_and_missing_metrics() {
        assert!(estimate(RUN, "a\nb", 0..1, width).is_none());
        assert!(estimate(RUN, &"W".repeat(60), 0..1, width).is_none());
        assert!(estimate(RUN, "word", 0..1, |_| 0.0).is_none());
    }

    #[test]
    fn rejects_empty_or_out_of_bounds_ranges() {
        for span in [0..0, 1..3, 2..usize::MAX] {
            assert!(estimate(RUN, "Hi", span, width).is_none());
        }
    }
}
