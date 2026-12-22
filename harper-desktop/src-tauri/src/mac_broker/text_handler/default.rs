use super::{TextHandler, TextResult, TextTarget};
use crate::write_back::{
    Editor,
    replace::{replace_edit, replace_edits},
};
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::TextEdit;

/// Reads and replaces AXValue for editors without a registered handler.
pub struct DefaultTextHandler;
impl TextHandler for DefaultTextHandler {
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
        replace_edit(target, snapshot, span, suggestion)
    }
    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()> {
        replace_edits(target, snapshot, edits)
    }
}
