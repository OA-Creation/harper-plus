//! Replaces the whole text of an editor that accepts AXValue writes.
use super::selection::{check_snapshot, utf16_range};
use super::{Editor, TextResult};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::{TextEdit, apply_edit};

pub fn replace_edit(
    target: &impl Editor,
    snapshot: &str,
    span: Span<char>,
    suggestion: &Suggestion,
) -> TextResult<()> {
    utf16_range(snapshot, span.start..span.end).ok_or("invalid suggestion span")?;
    let mut chars = snapshot.chars().collect();
    suggestion.apply(span, &mut chars);
    replace_value(target, snapshot, &chars.into_iter().collect::<String>())
}

pub fn replace_edits(target: &impl Editor, snapshot: &str, edits: Vec<TextEdit>) -> TextResult<()> {
    // One write, so that the editor never holds only some of the fixes.
    let updated = edits
        .iter()
        .rev()
        .try_fold(snapshot.to_owned(), |text, edit| {
            utf16_range(&text, edit.span.start..edit.span.end).ok_or("invalid suggestion span")?;
            Ok::<_, &str>(apply_edit(&text, edit))
        })?;
    replace_value(target, snapshot, &updated)
}

fn replace_value(target: &impl Editor, snapshot: &str, updated: &str) -> TextResult<()> {
    target.check_guard()?;
    target.check_focus()?;
    target.check_guard()?;
    check_snapshot(snapshot, &target.read_text()?)?;
    target.check_focus()?;
    target.check_guard()?;
    target.replace_text(updated)
}
