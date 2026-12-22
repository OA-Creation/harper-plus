use super::{TextHandler, TextResult, TextTarget};
use crate::write_back::{
    Editor,
    chromium::{apply_native_edit, apply_native_edits},
    discord::discord_range,
};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::TextEdit;

pub struct ChromiumTextHandler;

impl TextHandler for ChromiumTextHandler {
    fn read_text(&self, target: &TextTarget) -> TextResult<String> {
        Editor::read_text(target)
    }

    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()> {
        apply_native_edit(target, snapshot, span, suggestion, None, Ok, |_, _| {
            Ok(true)
        })
    }

    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()> {
        apply_native_edits(target, snapshot, edits, None, |_, _, _, _, range| Ok(range))
    }
}

/// Reads Discord's AX text but commits edits through native input to update its draft model.
pub struct DiscordTextHandler;
impl TextHandler for DiscordTextHandler {
    fn read_text(&self, target: &TextTarget) -> TextResult<String> {
        Editor::read_text(target)
    }
    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()> {
        apply_native_edit(
            target,
            snapshot,
            span,
            suggestion,
            None,
            |range| discord_range(target, snapshot, span, suggestion, range),
            |_, _| Ok(true),
        )
    }

    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()> {
        apply_native_edits(target, snapshot, edits, None, discord_range)
    }
}
