//! Replaces text through the accessibility attributes of an editor. Only the changed words are
//! written where the editor supports that, because a write of the whole AXValue is plain text and
//! loses bold, colors and links.
use super::chromium::{Caret, return_caret, shift_selection};
use super::selection::{check_snapshot, utf16_range};
use super::{CFRange, Editor, TextResult};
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
    let (span, text) = match suggestion {
        Suggestion::ReplaceWith(text) => (span, text.iter().collect()),
        Suggestion::InsertAfter(text) => (Span::new(span.end, span.end), text.iter().collect()),
        Suggestion::Remove => (span, String::new()),
    };
    replace_edits(target, snapshot, vec![TextEdit { span, text }])
}

/// The edits are in text order and do not overlap.
pub fn replace_edits(target: &impl Editor, snapshot: &str, edits: Vec<TextEdit>) -> TextResult<()> {
    // Check every edit before the first write, so that the editor never holds only some of them.
    let updated = edits
        .iter()
        .rev()
        .try_fold(snapshot.to_owned(), |text, edit| {
            utf16_range(&text, edit.span.start..edit.span.end).ok_or("invalid suggestion span")?;
            Ok::<_, &str>(apply_edit(&text, edit))
        })?;
    check_text(target, snapshot)?;
    let mut home = target.selected_range().ok();
    let mut text = snapshot.to_owned();
    // The last one first, so that the offsets of the others stay valid.
    for edit in edits.iter().rev() {
        let next = apply_edit(&text, edit);
        if next == text {
            continue;
        }
        let edit = with_character_before(&text, edit);
        let range =
            utf16_range(&text, edit.span.start..edit.span.end).ok_or("invalid suggestion span")?;
        let Some(caret) = home else {
            return replace_value(target, &text, &updated);
        };
        if !replace_range(target, &text, &edit, range, &next, caret)? {
            return replace_value(target, &text, &updated);
        }
        let end = range.location + edit.text.encode_utf16().count() as isize;
        home = Some(shift_selection(caret, range, end));
        text = next;
    }
    if let Some(home) = home.filter(|_| text != snapshot)
        && let Err(error) = move_caret(target, home)
    {
        eprintln!("Unable to return the caret after a suggestion: {error}");
    }
    Ok(())
}

/// An empty selection has no text that shows that it is in the right place, so an insertion also
/// replaces the character before it with itself.
fn with_character_before(text: &str, edit: &TextEdit) -> TextEdit {
    let before = edit.span.start.checked_sub(1);
    match before.and_then(|at| Some((at, text.chars().nth(at)?))) {
        Some((at, c)) if edit.span.is_empty() => TextEdit {
            span: Span::new(at, edit.span.end),
            text: format!("{c}{}", edit.text),
        },
        _ => edit.clone(),
    }
}

fn move_caret(target: &impl Editor, home: CFRange) -> TextResult<()> {
    target.check_focus()?;
    target.check_guard()?;
    target.set_selected_range(home)
}

fn check_text(target: &impl Editor, snapshot: &str) -> TextResult<()> {
    target.check_guard()?;
    target.check_focus()?;
    target.check_guard()?;
    let current = target.read_text()?;
    // The value has this character where a picture or a file is, and writing it back loses that.
    if current.contains('\u{fffc}') {
        return Err(PictureInText.into());
    }
    check_snapshot(snapshot, &current)
}

/// Selects `range` and replaces only that, after the caller checked the text. Returns `false` when
/// the editor does not support it and still has the old text. Unless the range was replaced, the
/// selection goes back to `home`.
fn replace_range(
    target: &impl Editor,
    snapshot: &str,
    edit: &TextEdit,
    range: CFRange,
    updated: &str,
    home: CFRange,
) -> TextResult<bool> {
    let before = target.selected_range()?;
    target.check_focus()?;
    target.check_guard()?;
    // From here on, a key that the user presses replaces the selected text.
    super::pending::mark_written(true);
    let result = replace_selection(target, snapshot, edit, range, updated);
    // A slow app can still show the selection from before the request. Requests arrive in order, so
    // this one also undoes a selection that shows later.
    if !matches!(result, Ok(true))
        && target.check_focus().is_ok()
        && let Ok(now) = target.selected_range()
        && (now == range || now == before)
        && target.set_selected_range(home).is_ok()
        && target.check_guard().is_ok()
        && result.is_ok()
    {
        super::pending::mark_written(false);
    }
    result
}

fn replace_selection(
    target: &impl Editor,
    snapshot: &str,
    edit: &TextEdit,
    range: CFRange,
    updated: &str,
) -> TextResult<bool> {
    if target.set_selected_range(range).is_err() {
        return Ok(false);
    }
    check_text(target, snapshot)?;
    let expected: String = snapshot
        .chars()
        .skip(edit.span.start)
        .take(edit.span.end - edit.span.start)
        .collect();
    if target.selected_text().ok().flatten().unwrap_or_default() != expected
        || target.selected_range().ok() != Some(range)
    {
        return Ok(false);
    }
    target.check_focus()?;
    target.check_guard()?;
    let result = target.replace_selected_text(&edit.text);
    // A slow app can report an error and still take the text, and some apps report success and
    // ignore it, so only the text decides.
    target.check_focus()?;
    target.check_guard()?;
    let actual = target.read_text()?;
    if actual == updated {
        return Ok(true);
    }
    if let Err(error) = result {
        eprintln!("The editor did not replace the selected text: {error}");
    }
    check_snapshot(snapshot, &actual)?;
    Ok(false)
}

/// Writes the whole text, for editors that cannot replace a selection.
fn replace_value(target: &impl Editor, snapshot: &str, updated: &str) -> TextResult<()> {
    check_text(target, snapshot)?;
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
    if let Err(error) = replace_edits(target, snapshot, vec![edit.clone()]) {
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
