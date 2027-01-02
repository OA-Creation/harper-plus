//! Writes suggestions into another app's editor. All access to the app goes through [`Editor`],
//! so tests can check the write steps against a fake app on any platform.
pub mod chromium;
pub mod discord;
pub mod pending;
pub mod replace;
pub mod selection;
#[cfg(test)]
mod tests;

#[cfg(target_os = "macos")]
pub use core_foundation::base::CFRange;

/// A range in UTF-16 units, like the Core Foundation type.
#[cfg(not(target_os = "macos"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CFRange {
    pub location: isize,
    pub length: isize,
}

pub type TextResult<T> = Result<T, Box<dyn std::error::Error>>;

/// The editor captured at lint time.
pub trait Editor: Clone + 'static {
    /// Prepared key presses that type one piece of text, or delete the selection.
    type Events;

    /// Fails when the input source changed or a key was pressed since the capture.
    fn check_guard(&self) -> TextResult<()>;
    /// Fails when another app or element has the focus, or the editor may now be a password field.
    fn check_focus(&self) -> TextResult<()>;
    /// Like `check_focus`, but `false` while the focus still returns from the Harper popup.
    fn focus_ready(&self, activate: bool) -> TextResult<bool>;
    /// Limits how long the app may take to answer, until the result is dropped.
    fn limit_wait(&self) -> TextResult<impl Sized + '_>;
    fn read_text(&self) -> TextResult<String>;
    fn replace_text(&self, text: &str) -> TextResult<()>;
    fn replace_selected_text(&self, text: &str) -> TextResult<()>;
    fn selected_range(&self) -> TextResult<CFRange>;
    fn set_selected_range(&self, range: CFRange) -> TextResult<()>;
    fn selected_text(&self) -> TextResult<Option<String>>;
    fn string_for_range(&self, range: CFRange) -> Option<String>;
    fn typing_events(text: &str) -> TextResult<Self::Events>;
    fn post(&self, events: &Self::Events);
}
