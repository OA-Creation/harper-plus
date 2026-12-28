//! Replaces the whole text of an editor that accepts AXValue writes.
use super::chromium::{Caret, return_caret, shift_selection};
use super::selection::{check_snapshot, utf16_range};
use super::{Editor, TextResult};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::{TextEdit, apply_edit};
use std::time::{Duration, Instant};

/// Nothing was written, because the text has a picture or a file.
#[derive(Debug)]
pub struct PictureInText;

impl std::fmt::Display for PictureInText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the text has a picture or a file")
    }
}

impl std::error::Error for PictureInText {}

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
    let current = target.read_text()?;
    // The value has this character where a picture or a file is, and writing it back loses that.
    if current.contains('\u{fffc}') {
        return Err(PictureInText.into());
    }
    check_snapshot(snapshot, &current)?;
    target.check_focus()?;
    target.check_guard()?;
    super::pending::mark_written(true);
    target.replace_text(updated)
}

/// Replaces one sentence, waits until the editor shows exactly the new text, and then returns the
/// caret to where the user had it.
pub fn replace_sentence<E: Editor>(target: &E, snapshot: &str, edit: &TextEdit) -> TextResult<()> {
    let range =
        utf16_range(snapshot, edit.span.start..edit.span.end).ok_or("invalid sentence span")?;
    target.check_guard()?;
    target.check_focus()?;
    let selection = target.selected_range()?;
    let end = range.location + edit.text.encode_utf16().count() as isize;
    let home = shift_selection(selection, range, end);
    let updated = apply_edit(snapshot, edit);
    if let Err(error) = replace_value(target, snapshot, &updated) {
        if !super::pending::may_have_written() {
            return Err(error);
        }
        // A slow app can report an error and still take the text, so only the text decides.
        eprintln!("The editor did not confirm a replaced sentence: {error}");
    }
    let target = target.clone();
    let snapshot = snapshot.to_owned();
    super::pending::schedule(Instant::now() + Duration::from_millis(400), move || {
        let _timeout = target.limit_wait()?;
        target.check_focus()?;
        target.check_guard()?;
        let actual = target.read_text()?;
        if actual == updated {
            let now = target.selected_range()?;
            return return_caret(&target, &updated, Caret { now, home });
        }
        check_snapshot(&snapshot, &actual)?;
        Ok(false)
    })
}
