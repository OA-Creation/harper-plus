//! Decides, node by node, whether a walk over another app's accessibility tree may read text.
use std::cell::Cell;

const PASSWORD_FIELD: &str = "AXSecureTextField";

/// Permission to read text during one pass over an editor. Once closed, it stays closed.
///
/// macOS may report a new input source only after the event loop has run, so `allowed` alone can
/// miss a switch in the middle of a pass. The key count comes from the window server and is always
/// current. Any key press may be a switch, so it ends the pass; the next one asks again.
pub struct ReadGate<'a> {
    allowed: &'a dyn Fn() -> bool,
    keys: &'a dyn Fn() -> u32,
    keys_at_start: u32,
    closed: Cell<Option<Closed>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    NotAllowed,
    KeyPressed,
}

impl<'a> ReadGate<'a> {
    pub fn new(allowed: &'a dyn Fn() -> bool, keys: &'a dyn Fn() -> u32) -> Self {
        Self {
            allowed,
            keys,
            keys_at_start: keys(),
            closed: Cell::new(None),
        }
    }

    pub fn is_open(&self) -> bool {
        self.check().is_none()
    }

    /// Why reading must stop, if it must.
    pub fn check(&self) -> Option<Closed> {
        if self.closed.get() != Some(Closed::NotAllowed) {
            if !(self.allowed)() {
                self.closed.set(Some(Closed::NotAllowed));
            } else if (self.keys)() != self.keys_at_start {
                self.closed.set(Some(Closed::KeyPressed));
            }
        }
        self.closed.get()
    }

    /// Runs `read` only while open, and drops its result if the gate closed in the meantime.
    pub fn read<T>(&self, read: impl FnOnce() -> T) -> Option<T> {
        let value = self.is_open().then(read)?;
        self.is_open().then_some(value)
    }
}

/// A string attribute of an accessibility element.
pub enum Attribute {
    Value(String),
    /// The app answered that the element has no such attribute, which is normal.
    Absent,
    /// The app did not give a usable answer.
    Unknown,
}

/// What a walk may do with a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Node {
    Editor,
    StaticText,
    /// Has no text of its own, but its children may.
    Container,
    /// A password field, or a node that may be one. Neither it nor its children may be read.
    Protected,
    /// The gate closed, so the walk must end.
    Closed,
}

/// Classifies a node without reading its text.
pub fn classify(
    gate: &ReadGate<'_>,
    role: impl FnOnce() -> Attribute,
    subrole: impl FnOnce() -> Attribute,
) -> Node {
    if !gate.is_open() {
        return Node::Closed;
    }
    let role = match role() {
        Attribute::Value(role) => role,
        Attribute::Absent => return Node::Container,
        Attribute::Unknown => return Node::Protected,
    };
    match role.as_str() {
        "AXTextArea" | "AXTextField" => match subrole() {
            Attribute::Value(subrole) if subrole != PASSWORD_FIELD => Node::Editor,
            Attribute::Absent => Node::Editor,
            Attribute::Value(_) | Attribute::Unknown => Node::Protected,
        },
        "AXStaticText" => Node::StaticText,
        PASSWORD_FIELD => Node::Protected,
        _ => Node::Container,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str) -> Attribute {
        Attribute::Value(text.to_owned())
    }

    fn classify_open(role: Attribute, subrole: Attribute) -> Node {
        classify(&ReadGate::new(&|| true, &|| 0), || role, || subrole)
    }

    #[test]
    fn editors_with_no_or_another_subrole_are_readable() {
        for role in ["AXTextArea", "AXTextField"] {
            assert_eq!(classify_open(value(role), Attribute::Absent), Node::Editor);
            assert_eq!(
                classify_open(value(role), value("AXSearchField")),
                Node::Editor
            );
        }
    }

    #[test]
    fn password_fields_and_unreadable_markers_are_protected() {
        for role in ["AXTextArea", "AXTextField"] {
            for subrole in [value(PASSWORD_FIELD), Attribute::Unknown] {
                assert_eq!(classify_open(value(role), subrole), Node::Protected);
            }
        }
        for role in [value(PASSWORD_FIELD), Attribute::Unknown] {
            assert_eq!(classify_open(role, Attribute::Absent), Node::Protected);
        }
    }

    #[test]
    fn other_nodes_are_walked_without_asking_for_a_subrole() {
        let gate = ReadGate::new(&|| true, &|| 0);
        for (role, node) in [
            (value("AXStaticText"), Node::StaticText),
            (value("AXGroup"), Node::Container),
            (Attribute::Absent, Node::Container),
        ] {
            assert_eq!(classify(&gate, || role, || panic!("not needed")), node);
        }
    }

    #[test]
    fn nothing_is_read_after_the_input_source_changes() {
        let allowed = Cell::new(true);
        let allow = || allowed.get();
        let gate = ReadGate::new(&allow, &|| 0);
        assert_eq!(gate.read(|| "first"), Some("first"));

        allowed.set(false);
        assert_eq!(gate.read(|| -> &str { panic!("read") }), None);
        assert_eq!(
            classify(&gate, || panic!("read"), || panic!("read")),
            Node::Closed
        );

        // Switching back does not revive a pass whose results were dropped.
        allowed.set(true);
        assert_eq!(gate.check(), Some(Closed::NotAllowed));
    }

    #[test]
    fn a_value_read_during_a_switch_is_dropped() {
        let allowed = Cell::new(true);
        let allow = || allowed.get();
        let gate = ReadGate::new(&allow, &|| 0);
        assert_eq!(gate.read(|| allowed.set(false)), None);
    }

    #[test]
    fn a_key_press_ends_the_pass_even_if_the_input_source_looks_unchanged() {
        let keys = Cell::new(7);
        let count = || keys.get();
        let gate = ReadGate::new(&|| true, &count);
        assert!(gate.is_open());
        keys.set(8);
        assert_eq!(gate.read(|| panic!("read")), None::<()>);
        assert_eq!(gate.check(), Some(Closed::KeyPressed));
        assert!(ReadGate::new(&|| true, &count).is_open());
    }

    #[test]
    fn a_disallowed_source_outranks_a_key_press() {
        let (allowed, keys) = (Cell::new(true), Cell::new(0));
        let allow = || allowed.get();
        let count = || keys.get();
        let gate = ReadGate::new(&allow, &count);
        keys.set(1);
        assert_eq!(gate.check(), Some(Closed::KeyPressed));
        allowed.set(false);
        assert_eq!(gate.check(), Some(Closed::NotAllowed));
    }
}
