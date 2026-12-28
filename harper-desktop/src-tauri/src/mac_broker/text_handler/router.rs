use super::*;
use std::collections::HashMap;

/// Routes by the captured editor's bundle ID. Only a missing registration selects
/// the fallback; a handler error must never trigger a second edit.
pub struct RoutingTextHandler {
    handlers: HashMap<&'static str, Box<dyn TextHandler>>,
    fallback: Box<dyn TextHandler>,
}
impl Default for RoutingTextHandler {
    fn default() -> Self {
        let mut handlers: HashMap<_, Box<dyn TextHandler>> = HashMap::new();
        for id in ["com.google.Chrome", "com.anthropic.claudefordesktop"] {
            handlers.insert(id, Box::new(ChromiumTextHandler));
        }
        handlers.insert("com.hnc.Discord", Box::new(DiscordTextHandler));
        Self {
            handlers,
            fallback: Box::new(DefaultTextHandler),
        }
    }
}
impl RoutingTextHandler {
    fn handler(&self, id: &str) -> &dyn TextHandler {
        self.handlers.get(id).unwrap_or(&self.fallback).as_ref()
    }
}
impl TextHandler for RoutingTextHandler {
    fn read_text(&self, target: &TextTarget) -> TextResult<String> {
        self.handler(&target.bundle_id).read_text(target)
    }
    fn write_text(
        &self,
        target: &TextTarget,
        snapshot: &str,
        span: Span<char>,
        suggestion: &Suggestion,
    ) -> TextResult<()> {
        self.handler(&target.bundle_id)
            .write_text(target, snapshot, span, suggestion)
    }
    fn write_fixes(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edits: Vec<TextEdit>,
    ) -> TextResult<()> {
        self.handler(&target.bundle_id)
            .write_fixes(target, snapshot, edits)
    }

    fn write_sentence(
        &self,
        target: &TextTarget,
        snapshot: &str,
        edit: TextEdit,
    ) -> TextResult<()> {
        self.handler(&target.bundle_id)
            .write_sentence(target, snapshot, edit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_input_routes_are_explicit_and_discord_keeps_its_handler() {
        let router = RoutingTextHandler::default();
        for id in [
            "com.google.Chrome",
            "com.anthropic.claudefordesktop",
            "com.hnc.Discord",
        ] {
            assert!(router.handlers.contains_key(id));
        }
        assert!(!router.handlers.contains_key("com.google.Chrome.other"));
    }
}
