mod default;
mod editor;
mod native;
mod router;
mod write_guard;
pub use crate::write_back::pending::{may_have_written, next_write, poll_write, schedule_write};
pub use crate::write_back::selection::{char_on_cursor_line, cursor_offset, utf16_range};
pub use write_guard::{WriteGuard, shortcut_key_count};

use crate::write_back::TextResult;
use accessibility::ui_element::AXUIElement;
use default::DefaultTextHandler;
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::TextEdit;
use native::{ChromiumTextHandler, DiscordTextHandler};
pub use router::RoutingTextHandler;
use std::sync::Arc;

/// Editor captured at lint time; popup callbacks keep this target even if focus moves.
#[derive(Clone)]
pub struct TextTarget {
    pub focused: AXUIElement,
    pub guard: WriteGuard,
    pub pid: i32,
    pub bundle_id: Arc<str>,
    pub element: AXUIElement,
}

/// App-specific text access, independent of lint geometry and popup focus.
pub trait TextHandler: Send + Sync {
    /// Read the editor snapshot to lint.
    fn read_text(&self, target: &TextTarget) -> TextResult<String>;
    /// Apply a suggestion at character offsets in the original snapshot (not UTF-16 offsets).
    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()>;
    /// Apply several edits, sorted and without overlaps, at character offsets in the original
    /// snapshot.
    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()>;
    /// Replace one whole sentence at character offsets in the original snapshot.
    fn write_sentence(&self, target: &TextTarget, snapshot: &str, edit: TextEdit)
    -> TextResult<()>;
}
