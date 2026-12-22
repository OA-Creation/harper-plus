use super::{CFRange, Editor, TextResult};
use harper_core::{Span, linting::Suggestion};

pub fn discord_range<E: Editor>(
    target: &E,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
    mut range: CFRange,
) -> TextResult<CFRange> {
    target.check_guard()?;
    let start = if matches!(suggestion, Suggestion::InsertAfter(_)) {
        span.end
    } else {
        span.start
    };
    let prefix = |n| snapshot.chars().take(n).collect::<String>();
    let location =
        discord_prefix_offset(target, &prefix(start)).ok_or("unmapped selection start")?;
    let end = discord_prefix_offset(target, &prefix(span.end)).ok_or("unmapped selection end")?;
    if end - location != range.length {
        return Err("non-text content inside edit".into());
    }
    range.location = location;
    Ok(range)
}

/// Discord may expose layout newlines around inline emoji in AXValue but omit them
/// from selectable text. Confirm the entire prefix against AXStringForRange before
/// using either coordinate system; do not guess when neither representation matches.
fn discord_prefix_offset(target: &impl Editor, prefix: &str) -> Option<isize> {
    for candidate in [prefix.to_owned(), prefix.replace('\n', "")] {
        let length = candidate.encode_utf16().count() as isize;
        if length == 0 {
            return Some(0);
        }
        let range = CFRange {
            location: 0,
            length,
        };
        target.check_guard().ok()?;
        if target.string_for_range(range).as_deref() == Some(&candidate) {
            return Some(length);
        }
        if !prefix.contains('\n') {
            break;
        }
    }
    None
}
