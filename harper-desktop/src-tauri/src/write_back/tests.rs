use super::chromium::{apply_native_edits, apply_native_suggestion};
use super::discord::discord_range;
use super::pending::{WriteFailure, may_have_written, next_write, poll_write, schedule_write};
use super::replace::{replace_edit, replace_edits, replace_sentence};
use super::selection::cursor_offset;
use super::{CFRange, Editor, TextResult};
use crate::read_gate::ReadGate;
use harper_core::{Span, linting::Suggestion};
use harper_llm::fix_all::{TextEdit, apply_edit};
use std::cell::{RefCell, RefMut};
use std::rc::Rc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Guard,
    Focus,
    Read,
    Range,
    Select,
    SelectedText,
    /// A key press, a whole-text write or new text for the selection.
    Write,
    /// The app did not take the text for its selection.
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    TypeKey,
    /// A key without text, such as the input source shortcut.
    PressShortcut,
    FocusOther,
    BecomePassword,
    MoveCaret,
    EditText,
}

/// A fake app. It handles posted keys between two polls, like a real app on its own thread.
#[derive(Default)]
struct App {
    text: Vec<u16>,
    selection: (usize, usize),
    /// For an app that reports a new selection one readback late: the reported and the next one.
    late_selection: Option<[(usize, usize); 2]>,
    /// For an app that takes a new selection only between two polls: the ones that wait.
    queued_selections: Option<Vec<(usize, usize)>>,
    keys: Vec<String>,
    focus_moved: bool,
    is_password: bool,
    keyboard_used: bool,
    ops: Vec<Op>,
    change: Option<(usize, Change)>,
    keys_per_poll: usize,
    ignores_selection: bool,
    refuses_text_write: bool,
    /// Reports success for a whole-text write, but keeps its text.
    ignores_text_write: bool,
    /// Like many apps: only the whole text can be written. `Some(true)` reports success anyway.
    no_selection_write: Option<bool>,
    whole_writes: usize,
    /// Reports an error for a text write, but takes the text.
    answers_too_late: bool,
    /// Where a text write leaves the caret.
    caret_after_text_write: Option<usize>,
    no_selected_text: bool,
    autocorrect: Option<(&'static str, &'static str)>,
    /// Like Discord: AXValue has line breaks that selections do not count.
    hides_newlines: bool,
    popup_polls: usize,
    activations: usize,
}

impl App {
    fn text(&self) -> String {
        String::from_utf16(&self.text).expect("a surrogate pair was split")
    }

    fn index(&self, offset: usize) -> usize {
        if !self.hides_newlines {
            return offset;
        }
        let mut visible = (0..self.text.len()).filter(|&i| self.text[i] != u16::from(b'\n'));
        visible.nth(offset).unwrap_or(self.text.len())
    }

    fn slice(&self, (start, end): (usize, usize)) -> Option<String> {
        let units = self.text.get(self.index(start)..self.index(end))?;
        let hidden = |unit: &u16| self.hides_newlines && *unit == u16::from(b'\n');
        let units: Vec<u16> = units.iter().copied().filter(|u| !hidden(u)).collect();
        String::from_utf16(&units).ok()
    }

    fn insert(&mut self, text: &str) {
        if self.focus_moved {
            return; // The keys go to another field, such as a password field.
        }
        let text = match self.autocorrect {
            Some((from, to)) if from == text => to,
            _ => text,
        };
        let (start, end) = self.selection;
        let range = self.index(start)..self.index(end);
        self.text.splice(range, text.encode_utf16());
        let caret = start + text.encode_utf16().count();
        self.selection = (caret, caret);
    }

    fn handle_keys(&mut self) {
        for selection in self.queued_selections.iter_mut().flat_map(|q| q.drain(..)) {
            self.selection = selection;
        }
        for text in self
            .keys
            .drain(..self.keys_per_poll.min(self.keys.len()))
            .collect::<Vec<_>>()
        {
            self.insert(&text);
        }
    }

    fn apply(&mut self, change: Change) {
        match change {
            Change::TypeKey => {
                self.keyboard_used = true;
                self.insert("X");
            }
            Change::PressShortcut => self.keyboard_used = true,
            Change::BecomePassword => self.is_password = true,
            Change::FocusOther => self.focus_moved = true,
            Change::MoveCaret => self.selection = (2, 2),
            Change::EditText => self.text.extend(" more".encode_utf16()),
        }
    }

    fn shown_selection(&self) -> (usize, usize) {
        self.late_selection
            .map_or(self.selection, |[shown, _]| shown)
    }

    fn writes(&self) -> usize {
        self.ops.iter().filter(|op| **op == Op::Write).count()
    }
}

#[derive(Clone)]
struct Fake(Rc<RefCell<App>>);

impl Fake {
    fn new(text: &str) -> Self {
        Self::with(text, |_| {})
    }

    fn with(text: &str, setup: impl FnOnce(&mut App)) -> Self {
        let mut app = App {
            text: text.encode_utf16().collect(),
            keys_per_poll: usize::MAX,
            ..App::default()
        };
        setup(&mut app);
        Self(Rc::new(RefCell::new(app)))
    }

    /// Records the call, after the planned change if this is its moment.
    fn op(&self, op: Op) -> RefMut<'_, App> {
        let mut app = self.0.borrow_mut();
        let call = app.ops.len();
        if let Some((_, change)) = app.change.take_if(|(at, _)| *at == call) {
            app.apply(change);
        }
        app.ops.push(op);
        app
    }

    fn text(&self) -> String {
        self.0.borrow().text()
    }
}

impl Editor for Fake {
    type Events = String;

    fn check_guard(&self) -> TextResult<()> {
        match self.op(Op::Guard).keyboard_used {
            true => Err("keyboard".into()),
            false => Ok(()),
        }
    }
    fn check_focus(&self) -> TextResult<()> {
        let app = self.op(Op::Focus);
        match app.focus_moved || app.is_password {
            true => Err("focus".into()),
            false => Ok(()),
        }
    }
    fn focus_ready(&self, activate: bool) -> TextResult<bool> {
        let mut app = self.0.borrow_mut();
        app.activations += usize::from(activate);
        if app.popup_polls > 0 {
            app.popup_polls -= 1;
            return Ok(false);
        }
        drop(app);
        self.check_focus().map(|()| true)
    }
    fn limit_wait(&self) -> TextResult<impl Sized + '_> {
        Ok(())
    }
    fn read_text(&self) -> TextResult<String> {
        Ok(self.op(Op::Read).text())
    }
    fn replace_text(&self, text: &str) -> TextResult<()> {
        let mut app = self.op(Op::Write);
        if app.refuses_text_write {
            return Err("not writable".into());
        }
        app.whole_writes += 1;
        if app.ignores_text_write {
            return Ok(());
        }
        app.text = text.encode_utf16().collect();
        if let Some(caret) = app.caret_after_text_write {
            app.selection = (caret, caret);
        }
        if app.answers_too_late {
            return Err("timed out".into());
        }
        Ok(())
    }
    fn replace_selected_text(&self, text: &str) -> TextResult<()> {
        let refused = self.0.borrow().no_selection_write;
        if let Some(claims_success) = refused {
            self.op(Op::Refused);
            return claims_success.then_some(()).ok_or("not writable".into());
        }
        let mut app = self.op(Op::Write);
        app.insert(text);
        if app.answers_too_late {
            return Err("timed out".into());
        }
        Ok(())
    }
    fn selected_range(&self) -> TextResult<CFRange> {
        let mut app = self.op(Op::Range);
        let selection = app.selection;
        if let Some(late) = &mut app.late_selection {
            *late = [late[1], selection];
        }
        let (start, end) = app.shown_selection();
        Ok(CFRange {
            location: start as isize,
            length: (end - start) as isize,
        })
    }
    fn set_selected_range(&self, range: CFRange) -> TextResult<()> {
        let mut app = self.op(Op::Select);
        if !app.ignores_selection {
            let start = range.location as usize;
            let selection = (start, start + range.length as usize);
            match &mut app.queued_selections {
                Some(queue) => queue.push(selection),
                None => app.selection = selection,
            }
        }
        Ok(())
    }
    fn selected_text(&self) -> TextResult<Option<String>> {
        let app = self.op(Op::SelectedText);
        Ok(app
            .slice(app.shown_selection())
            .filter(|_| !app.no_selected_text))
    }
    fn string_for_range(&self, range: CFRange) -> Option<String> {
        let start = range.location as usize;
        self.0
            .borrow()
            .slice((start, start + range.length as usize))
    }
    fn typing_events(text: &str) -> TextResult<String> {
        Ok(text.to_owned())
    }
    fn post(&self, text: &String) {
        self.op(Op::Write).keys.push(text.clone());
    }
}

/// The write path of an app.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Path {
    Replace,
    /// `Replace` in an app that takes only a whole text.
    Whole,
    Native,
    Discord,
    /// The strip in an app that takes text for its selection.
    Sentence,
    /// The strip in an app that takes only a whole text.
    WholeSentence,
}

const TYPED: [Path; 2] = [Path::Native, Path::Discord];
/// The write paths of the strip.
const STRIP: [Path; 4] = [
    Path::Sentence,
    Path::WholeSentence,
    Path::Native,
    Path::Discord,
];
const ALL: [Path; 4] = [Path::Replace, Path::Whole, Path::Native, Path::Discord];

fn click(app: &Fake, path: Path, snapshot: &str, edits: Vec<TextEdit>) {
    let snapshot = snapshot.to_owned();
    if matches!(path, Path::Whole | Path::WholeSentence) {
        app.0.borrow_mut().no_selection_write = Some(false);
    }
    schedule_write(app.clone(), move |target| match path {
        Path::Replace | Path::Whole => replace_edits(target, &snapshot, edits),
        Path::Native => apply_native_edits(target, &snapshot, edits, None, |_, _, _, _, r| Ok(r)),
        Path::Discord => apply_native_edits(target, &snapshot, edits, None, discord_range),
        Path::Sentence | Path::WholeSentence => replace_sentence(target, &snapshot, &edits[0]),
    });
}

/// Runs the event loop until the write ends.
fn finish(app: &Fake) -> TextResult<()> {
    while next_write().is_some() {
        poll_write(true)?;
        app.0.borrow_mut().handle_keys();
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn write(app: &Fake, path: Path, edits: &[TextEdit]) -> TextResult<()> {
    click(app, path, &app.text(), edits.to_vec());
    finish(app)
}

/// Replaces each `(old, new)`, in text order.
fn edits(text: &str, changes: &[(&str, &str)]) -> Vec<TextEdit> {
    let edit = |(old, new): &(&str, &str)| {
        let start = text[..text.find(old).unwrap()].chars().count();
        TextEdit {
            span: Span::new(start, start + old.chars().count()),
            text: (*new).to_owned(),
        }
    };
    changes.iter().map(edit).collect()
}

const TEXT: &str = "😃 teh cat 你好 recieve it";

fn two_fixes() -> Vec<TextEdit> {
    edits(
        TEXT,
        &[("teh", "the"), ("recieve", "receive and then keep all of")],
    )
}

const FIXED: &str = "😃 the cat 你好 receive and then keep all of it";

#[test]
fn fix_all_keeps_emoji_chinese_and_long_text() {
    let long = "句子😃 fine. ".repeat(2000);
    for (before, after) in [("", ""), (long.as_str(), long.as_str())] {
        let text = format!("{before}{TEXT}{after}");
        let offset = before.chars().count();
        let mut fixes = two_fixes();
        for fix in &mut fixes {
            fix.span.push_by(offset);
        }
        for path in ALL {
            let app = Fake::new(&text);
            write(&app, path, &fixes).unwrap();
            assert_eq!(app.text(), format!("{before}{FIXED}{after}"), "{path:?}");
        }
    }
}

#[test]
fn single_suggestions_change_only_their_span() {
    let text = "👩‍👩‍👧 好 the the end";
    let span = Span::new(8, 11);
    for (suggestion, expected) in [
        (
            Suggestion::ReplaceWith("一😃".chars().collect()),
            "👩‍👩‍👧 好 一😃 the end",
        ),
        (Suggestion::InsertAfter(vec![',']), "👩‍👩‍👧 好 the, the end"),
        (Suggestion::Remove, "👩‍👩‍👧 好  the end"),
    ] {
        for native in [false, true] {
            let app = Fake::new(text);
            let suggestion = suggestion.clone();
            schedule_write(app.clone(), move |target| {
                if native {
                    apply_native_suggestion(target, text, span, &suggestion, |_, _, _, _, r| Ok(r))
                } else {
                    replace_edit(target, text, span, &suggestion)
                }
            });
            finish(&app).unwrap();
            assert_eq!(app.text(), expected);
        }
    }
}

/// Makes one change before each call into the app in turn. After the first call that can see the
/// change, nothing more may be written.
#[test]
fn a_change_at_any_moment_stops_all_later_writes() {
    for path in ALL {
        let clean = Fake::new(TEXT);
        write(&clean, path, &two_fixes()).unwrap();
        let clean = clean.0.borrow().ops.clone();
        for (change, sees) in [
            (Change::TypeKey, Op::Guard),
            (Change::FocusOther, Op::Focus),
            (Change::BecomePassword, Op::Focus),
            (Change::MoveCaret, Op::Range),
            (Change::EditText, Op::Read),
        ] {
            // Until the first look at the selection, the user may move the caret.
            let first = match change {
                Change::MoveCaret if matches!(path, Path::Replace | Path::Whole) => continue,
                Change::MoveCaret => clean.iter().position(|op| *op == Op::Range).unwrap() + 1,
                _ => 0,
            };
            for at in first..clean.len() {
                let app = Fake::with(TEXT, |app| app.change = Some((at, change)));
                let _ = write(&app, path, &two_fixes());
                let app = app.0.borrow();
                let later = &app.ops[at..];
                // Selecting the word overrides a caret move that no call saw.
                let seen = later
                    .iter()
                    .position(|op| *op == sees || change == Change::MoveCaret && *op == Op::Select);
                if let Some(seen) = seen.filter(|&seen| later[seen] == sees) {
                    assert!(
                        !later[seen..].contains(&Op::Write),
                        "{path:?} {change:?} before call {at}: {later:?}"
                    );
                    if change == Change::BecomePassword {
                        let reads = |op: &Op| matches!(op, Op::Read | Op::SelectedText);
                        assert!(!later[seen..].iter().any(reads), "{path:?} read at {at}");
                    }
                }
            }
        }
    }
}

#[test]
fn the_last_calls_before_a_write_check_text_selection_focus_and_keyboard() {
    let typed = [Op::SelectedText, Op::Range, Op::Focus, Op::Guard].as_slice();
    for (path, last_calls) in [
        (Path::Replace, typed),
        (Path::Whole, [Op::Read, Op::Focus, Op::Guard].as_slice()),
        (Path::Native, typed),
        (Path::Discord, typed),
    ] {
        let app = Fake::new(TEXT);
        write(&app, path, &two_fixes()).unwrap();
        let ops = &app.0.borrow().ops;
        for at in 1..ops.len() {
            if ops[at] == Op::Write && ops[at - 1] != Op::Write {
                assert!(ops[..at].ends_with(last_calls), "{path:?}: {ops:?}");
                let selected = ops[..at].iter().rposition(|op| *op == Op::Select);
                assert!(ops[selected.unwrap_or(0)..at].contains(&Op::Read));
            }
        }
    }
}

#[test]
fn slow_typing_is_awaited_and_never_repeated() {
    for path in TYPED {
        let app = Fake::with(TEXT, |app| app.keys_per_poll = 1);
        write(&app, path, &two_fixes()).unwrap();
        assert_eq!(app.text(), FIXED);
        // "receive and then keep all of" needs two key events.
        assert_eq!(app.0.borrow().writes(), 3);
    }
}

#[test]
fn a_selection_that_shows_late_is_awaited() {
    for path in TYPED {
        let app = Fake::with(TEXT, |app| app.late_selection = Some([(0, 0); 2]));
        write(&app, path, &two_fixes()).unwrap();
        assert_eq!(app.text(), FIXED);
    }
}

#[test]
fn unanswered_typing_times_out_without_a_retry_or_the_next_fix() {
    for path in TYPED {
        let app = Fake::with(TEXT, |app| app.keys_per_poll = 0);
        assert!(write(&app, path, &two_fixes()).is_err());
        assert_eq!(app.text(), TEXT);
        assert_eq!(app.0.borrow().writes(), 2);
    }
}

#[test]
fn an_app_that_alters_the_typed_text_stops_the_remaining_fixes() {
    let fixes = edits(TEXT, &[("teh", "the"), ("recieve", "receive")]);
    for path in TYPED {
        let app = Fake::with(TEXT, |app| app.autocorrect = Some(("receive", "Receive")));
        assert!(write(&app, path, &fixes).is_err());
        assert_eq!(app.text(), "😃 teh cat 你好 Receive it");
    }
}

#[test]
fn clicking_twice_writes_once() {
    let fixes = edits(TEXT, &[("teh", "the the")]);
    for path in ALL {
        let app = Fake::new(TEXT);
        click(&app, path, TEXT, fixes.clone());
        click(&app, path, TEXT, fixes.clone());
        finish(&app).unwrap();
        // A click on a popup that is still open after the write has an old snapshot.
        click(&app, path, TEXT, fixes.clone());
        assert!(finish(&app).is_err());
        assert_eq!(app.text(), apply_edit(TEXT, &fixes[0]));
        assert_eq!(app.0.borrow().writes(), 1);
    }
}

#[test]
fn a_second_click_before_the_typed_text_shows_is_refused() {
    let fixes = edits(TEXT, &[("teh", "the the")]);
    for path in TYPED {
        let app = Fake::with(TEXT, |app| app.keys_per_poll = 0);
        click(&app, path, TEXT, fixes.clone());
        while app.0.borrow().writes() == 0 {
            poll_write(true).unwrap();
        }
        click(&app, path, TEXT, fixes.clone());
        app.0.borrow_mut().keys_per_poll = 1;
        finish(&app).unwrap();
        assert_eq!(app.text(), apply_edit(TEXT, &fixes[0]));
        assert_eq!(app.0.borrow().writes(), 1);
    }
}

#[test]
fn editors_with_partial_support_keep_their_text() {
    type Setup = fn(&mut App);
    let setups: [(Path, Setup); 3] = [
        (Path::Whole, |app| app.refuses_text_write = true),
        (Path::Native, |app| app.ignores_selection = true),
        (Path::Native, |app| app.no_selected_text = true),
    ];
    for (path, setup) in setups {
        let app = Fake::with(TEXT, setup);
        assert!(write(&app, path, &two_fixes()).is_err());
        assert_eq!(app.text(), TEXT);
        assert_eq!(app.0.borrow().selection, (0, 0));
        assert!(app.0.borrow().keys.is_empty());
    }
}

#[test]
fn discord_maps_layout_newlines_and_refuses_an_edit_across_them() {
    let text = "hi\n😃\nteh cat";
    let app = Fake::with(text, |app| app.hides_newlines = true);
    write(&app, Path::Discord, &edits(text, &[("teh", "the")])).unwrap();
    assert_eq!(app.text(), "hi\n😃\nthe cat");

    // The plain Chromium path would select the wrong text here, so it must refuse.
    for (path, old) in [(Path::Native, "teh"), (Path::Discord, "😃\nteh")] {
        let app = Fake::with(text, |app| app.hides_newlines = true);
        assert!(write(&app, path, &edits(text, &[(old, "x")])).is_err());
        assert_eq!(app.text(), text);
    }
}

#[test]
fn waits_for_the_popup_to_give_the_focus_back() {
    for path in ALL {
        let app = Fake::with(TEXT, |app| app.popup_polls = 2);
        write(&app, path, &two_fixes()).unwrap();
        assert_eq!(app.text(), FIXED);
        assert_eq!(app.0.borrow().activations, 1);

        let app = Fake::with(TEXT, |app| app.popup_polls = usize::MAX);
        assert!(write(&app, path, &two_fixes()).is_err());
        assert_eq!(app.0.borrow().writes(), 0);
    }
}

#[test]
fn pausing_before_the_keys_restores_the_selection() {
    let app = Fake::with(TEXT, |app| app.selection = (4, 6));
    click(&app, Path::Native, TEXT, two_fixes());
    while !app.0.borrow().ops.contains(&Op::Select) {
        poll_write(true).unwrap();
    }
    assert_ne!(app.0.borrow().selection, (4, 6));
    assert!(poll_write(false).is_err());
    assert_eq!(app.0.borrow().selection, (4, 6));
    assert_eq!(app.0.borrow().writes(), 0);
    assert_eq!(app.text(), TEXT);
}

/// Otherwise the word stays selected and the next key replaces it.
#[test]
fn a_cancelled_write_restores_only_its_own_selection_in_the_same_editor() {
    let clean = Fake::new(TEXT);
    write(&clean, Path::Native, &two_fixes()).unwrap();
    let calls = clean.0.borrow().ops.len();
    let word = (14, 21);
    for (change, expected) in [
        (Change::PressShortcut, (4, 6)),
        (Change::MoveCaret, (2, 2)),
        (Change::FocusOther, word),
        (Change::BecomePassword, word),
    ] {
        let mut cancelled = 0;
        for at in 0..calls {
            let app = Fake::with(TEXT, |app| {
                app.selection = (4, 6);
                app.change = Some((at, change));
            });
            let result = write(&app, Path::Native, &two_fixes());
            let app = app.0.borrow();
            if app.ops.contains(&Op::Select) && app.writes() == 0 {
                assert!(result.is_err());
                assert_eq!(app.text(), TEXT);
                assert_eq!(app.selection, expected, "{change:?} before call {at}");
                cancelled += 1;
            }
        }
        assert!(cancelled > 0, "{change:?}");
    }
}

fn selection_after(path: Path, text: &str, selection: (usize, usize), fixes: &[TextEdit]) -> App {
    let app = Fake::with(text, |app| {
        app.selection = selection;
        app.hides_newlines = path == Path::Discord;
        app.late_selection = Some([selection; 2]);
    });
    write(&app, path, fixes).unwrap();
    app.0.take()
}

#[test]
fn the_caret_returns_to_where_the_user_had_it() {
    // UTF-16 offsets: "teh" is 3..6, "recieve" is 14..21, and the text ends at 24.
    let one = edits(TEXT, &[("teh", "the the")]);
    let two = two_fixes();
    for path in TYPED {
        for (fixes, before, after) in [
            (&one, (24, 24), (28, 28)),
            (&one, (0, 0), (0, 0)),
            (&one, (3, 3), (3, 3)),
            (&one, (4, 4), (10, 10)),
            (&one, (6, 6), (10, 10)),
            (&one, (7, 10), (11, 14)),
            (&two, (24, 24), (45, 45)),
            (&two, (8, 8), (8, 8)),
            (&two, (0, 24), (0, 45)),
        ] {
            let app = selection_after(path, TEXT, before, fixes);
            assert_eq!(app.selection, after, "{path:?} from {before:?}");
        }
    }
    let text = "hi\n😃\nteh cat";
    let app = selection_after(
        Path::Discord,
        text,
        (11, 11),
        &edits(text, &[("teh", "them")]),
    );
    assert_eq!(app.text(), "hi\n😃\nthem cat");
    assert_eq!(app.selection, (12, 12));
}

#[test]
fn the_caret_stays_when_the_user_or_the_app_changes_something_first() {
    let end = (24, 24);
    let fixes = edits(TEXT, &[("teh", "the the")]);
    for path in TYPED {
        let start = |change| {
            Fake::with(TEXT, |app| {
                app.selection = end;
                app.change = change;
            })
        };
        let clean = start(None);
        write(&clean, path, &fixes).unwrap();
        let ops = clean.0.borrow().ops.clone();
        let typed = ops.iter().position(|op| *op == Op::Write).unwrap();
        let last = ops.iter().rposition(|op| *op == Op::Select).unwrap();
        assert!(last > typed);
        assert!(ops[..last].ends_with(&[Op::Focus, Op::Range, Op::Guard]));
        for (change, sees) in [
            (Change::TypeKey, Op::Guard),
            (Change::PressShortcut, Op::Guard),
            (Change::FocusOther, Op::Focus),
            (Change::BecomePassword, Op::Focus),
            (Change::MoveCaret, Op::Range),
            (Change::EditText, Op::Read),
        ] {
            for at in typed + 1..last {
                let app = start(Some((at, change)));
                let _ = write(&app, path, &fixes);
                let app = app.0.borrow();
                let seen = ops[at..last].contains(&sees);
                let moved = app.ops[typed..].contains(&Op::Select);
                assert_eq!(moved, !seen, "{path:?} {change:?} before call {at}");
            }
        }
    }
}

#[test]
fn a_click_after_the_last_focus_check_keeps_the_new_caret() {
    let fixes = edits(TEXT, &[("teh", "the the")]);
    let start = |change| {
        Fake::with(TEXT, |app| {
            app.selection = (24, 24);
            app.change = change;
        })
    };
    let clean = start(None);
    write(&clean, Path::Native, &fixes).unwrap();
    let ops = clean.0.borrow().ops.clone();
    let focus = ops.iter().rposition(|op| *op == Op::Focus).unwrap();
    let app = start(Some((focus + 1, Change::MoveCaret)));
    write(&app, Path::Native, &fixes).unwrap();
    assert_eq!(app.0.borrow().selection, (2, 2));
}

/// The text is already fixed, so the user must not see a warning.
#[test]
fn a_caret_that_cannot_return_is_not_a_failed_write() {
    let fixes = edits(TEXT, &[("teh", "the the")]);
    for change in [
        None,
        Some(Change::TypeKey),
        Some(Change::FocusOther),
        Some(Change::MoveCaret),
    ] {
        let app = Fake::with(TEXT, |app| app.selection = (24, 24));
        click(&app, Path::Native, TEXT, fixes.clone());
        while app.0.borrow().text() == TEXT {
            poll_write(true).unwrap();
            app.0.borrow_mut().handle_keys();
        }
        poll_write(true).unwrap();
        assert!(next_write().is_some());
        let calls = app.0.borrow().ops.len();
        if let Some(change) = change {
            app.0.borrow_mut().apply(change);
            finish(&app).unwrap();
        } else {
            // Checking is paused, for example by another input source.
            poll_write(false).unwrap();
            assert_eq!(app.0.borrow().ops.len(), calls);
        }
        assert!(next_write().is_none());
        assert!(!app.0.borrow().ops[calls..].contains(&Op::Select));
    }
}

#[test]
fn the_cursor_is_used_only_when_the_editor_confirms_the_text_before_it() {
    let text = "hi\n😃\nteh cat";
    let offset = |end: usize, hides_newlines, allowed: bool| {
        let app = Fake::with(text, |app| {
            app.selection = (end, end);
            app.hides_newlines = hides_newlines;
        });
        let allowed = || allowed;
        cursor_offset(&app, text, &ReadGate::new(&allowed, &|| 0))
    };
    for (end, expected) in [(0, Some(0)), (3, Some(3)), (5, Some(4)), (13, Some(12))] {
        assert_eq!(offset(end, false, true), expected, "{end}");
    }
    assert_eq!(offset(4, false, true), None, "inside the emoji");
    assert_eq!(offset(2, false, true), Some(2), "at the end of a line");
    assert_eq!(offset(1, true, true), Some(1));
    for end in [2, 4, 11] {
        assert_eq!(offset(end, true, true), None, "a hidden break: {end}");
    }
    assert_eq!(offset(3, false, false), None);
}

const SAID_TWICE: &str = "I like 茶 😃 much. Ok.\nI like 茶 😃 much.\r\n\tBye 👩‍👩‍👧.";
const VERSION: &str = "I really enjoy 茶 😃 with all of my friends.";

/// Replaces the second of two equal sentences.
fn second_sentence() -> TextEdit {
    TextEdit {
        span: Span::new(21, 37),
        text: VERSION.to_owned(),
    }
}

#[test]
fn only_the_sentence_at_the_cursor_is_replaced_and_the_caret_returns() {
    let sentence: String = SAID_TWICE.chars().skip(21).take(16).collect();
    assert_eq!(sentence, "I like 茶 😃 much.");
    let expected = format!("I like 茶 😃 much. Ok.\n{VERSION}\r\n\tBye 👩‍👩‍👧.");
    let units = |text: &str| text.encode_utf16().count();
    let (start, old_end) = (22, 22 + units(&sentence));
    let new_end = start + units(VERSION);
    let last = units(SAID_TWICE);
    for path in STRIP {
        for (before, after) in [
            (0, 0),
            (start, start),
            (start + 4, new_end),
            (old_end, new_end),
            (last, units(&expected)),
        ] {
            for caret_after_text_write in [0, 5, units(&expected)] {
                let app = Fake::with(SAID_TWICE, |app| {
                    app.selection = (before, before);
                    app.caret_after_text_write = Some(caret_after_text_write);
                });
                write(&app, path, &[second_sentence()]).unwrap();
                assert_eq!(app.text(), expected, "{path:?}");
                assert_eq!(app.0.borrow().selection, (after, after), "{path:?}");
            }
        }
    }
}

/// The strip says "your text is unchanged" exactly when `may_have_written` is false.
#[test]
fn a_change_at_any_moment_never_damages_the_text_around_the_sentence() {
    for path in STRIP {
        let clean = Fake::new(SAID_TWICE);
        write(&clean, path, &[second_sentence()]).unwrap();
        let clean = clean.0.borrow().ops.clone();
        for change in [
            Change::TypeKey,
            Change::PressShortcut,
            Change::FocusOther,
            Change::BecomePassword,
            Change::EditText,
        ] {
            let mut refused = 0;
            for at in 0..clean.len() {
                let app = Fake::with(SAID_TWICE, |app| app.change = Some((at, change)));
                let result = write(&app, path, &[second_sentence()]);
                let app = app.0.borrow();
                let seen = format!("{path:?} {change:?} before call {at}");
                assert!(app.writes() == 0 || may_have_written(), "{seen}");
                if !may_have_written() {
                    assert!(result.is_err());
                    refused += 1;
                    // Only what the user did, next to all of the old text.
                    let text = app.text().replacen('X', "", 1).replace(" more", "");
                    assert_eq!(text, SAID_TWICE, "{seen}");
                }
            }
            assert!(refused > 0, "{path:?} {change:?}");
        }
    }
}

#[test]
fn a_whole_text_write_is_confirmed_by_reading_the_text() {
    let one = || vec![second_sentence()];
    let app = Fake::with(SAID_TWICE, |app| app.answers_too_late = true);
    write(&app, Path::WholeSentence, &one()).unwrap();
    assert!(app.text().contains(VERSION));

    let app = Fake::with(SAID_TWICE, |app| app.refuses_text_write = true);
    assert!(write(&app, Path::WholeSentence, &one()).is_err());
    assert!(may_have_written());
    assert_eq!(app.text(), SAID_TWICE);
    assert_eq!(app.0.borrow().writes(), 1);
}

#[test]
fn a_text_with_a_picture_is_not_written_back_as_a_whole() {
    for text in [
        "\u{fffc} teh cat recieve it",
        "a teh\u{fffc} cat recieve it",
        "a teh cat recieve it \u{fffc}",
    ] {
        let both = edits(text, &[("teh", "the"), ("recieve", "receive")]);
        // The picture is inside the changed place.
        let around = edits(text, &[(text, "the cat")]);
        for (path, fixes) in [
            (Path::Replace, &both[..]),
            (Path::Replace, &both[..1]),
            (Path::Replace, &around),
            (Path::Sentence, &both[..1]),
            (Path::Sentence, &around),
        ] {
            let app = Fake::new(text);
            let error = write(&app, path, fixes).unwrap_err();
            assert_eq!(WriteFailure::of(&*error), WriteFailure::PictureInText);
            assert!(!may_have_written());
            assert_eq!(app.0.borrow().writes(), 0);
            assert_eq!(app.text(), text);
        }

        let suggest = |app: &Fake, snapshot: &str, span| {
            let snapshot = snapshot.to_owned();
            let the = Suggestion::ReplaceWith("the".chars().collect());
            schedule_write(app.clone(), move |target| {
                replace_edit(target, &snapshot, span, &the)
            });
            finish(app)
        };
        for span in [both[0].span, around[0].span] {
            let app = Fake::new(text);
            let error = suggest(&app, text, span).unwrap_err();
            assert_eq!(WriteFailure::of(&*error), WriteFailure::PictureInText);
            assert_eq!(app.0.borrow().writes(), 0);
            assert_eq!(app.text(), text);
        }

        // The picture was added after the text was checked.
        let app = Fake::new(text);
        let before = text.replace('\u{fffc}', "");
        let span = edits(&before, &[("teh", "the")])[0].span;
        let error = suggest(&app, &before, span).unwrap_err();
        assert_eq!(WriteFailure::of(&*error), WriteFailure::PictureInText);
        let fixes = edits(&before, &[("teh", "the"), ("recieve", "receive")]);
        click(&app, Path::Replace, &before, fixes);
        let error = finish(&app).unwrap_err();
        assert_eq!(WriteFailure::of(&*error), WriteFailure::PictureInText);
        assert_eq!(app.0.borrow().writes(), 0);
        assert_eq!(app.text(), text);

        let app = Fake::new(&before);
        suggest(&app, &before, span).unwrap();
        assert_eq!(app.text(), before.replace("teh", "the"));
    }
}

#[test]
fn a_second_click_on_a_version_is_refused() {
    for path in STRIP {
        let app = Fake::new(SAID_TWICE);
        click(&app, path, SAID_TWICE, vec![second_sentence()]);
        assert!(!schedule_write(app.clone(), |_| panic!("must not run")));
        finish(&app).unwrap();
        // The old answer does not fit the new text.
        click(&app, path, SAID_TWICE, vec![second_sentence()]);
        assert!(finish(&app).is_err());
        assert!(!may_have_written());
        assert_eq!(app.text().matches(VERSION).count(), 1);
    }
}

#[test]
fn only_the_changed_words_are_written_when_the_editor_supports_it() {
    let insert = TextEdit {
        span: Span::new(5, 5),
        text: ",".to_owned(),
    };
    let first = TextEdit {
        span: Span::new(0, 0),
        text: "Oh ".to_owned(),
    };
    let remove = edits(TEXT, &[("teh ", "")]);
    for (fixes, before, after) in [
        (two_fixes(), (24, 24), (45, 45)),
        (two_fixes(), (8, 8), (8, 8)),
        (vec![insert], (24, 24), (25, 25)),
        (vec![first], (7, 10), (10, 13)),
        (remove, (4, 4), (3, 3)),
    ] {
        let app = Fake::with(TEXT, |app| app.selection = before);
        write(&app, Path::Replace, &fixes).unwrap();
        let expected = fixes
            .iter()
            .rev()
            .fold(TEXT.to_owned(), |text, edit| apply_edit(&text, edit));
        assert_eq!(app.text(), expected);
        assert_eq!(app.0.borrow().whole_writes, 0);
        assert_eq!(app.0.borrow().selection, after, "{fixes:?}");
    }
}

#[test]
fn an_editor_without_a_usable_selection_gets_the_whole_text_once() {
    type Setup = fn(&mut App);
    let setups: [Setup; 6] = [
        |app| app.no_selection_write = Some(false),
        |app| app.no_selection_write = Some(true),
        |app| app.ignores_selection = true,
        |app| app.no_selected_text = true,
        |app| app.late_selection = Some([(4, 6); 2]),
        |app| app.queued_selections = Some(Vec::new()),
    ];
    for (number, setup) in setups.into_iter().enumerate() {
        for ignores_text_write in [false, true] {
            let app = Fake::with(TEXT, |app| {
                app.selection = (4, 6);
                app.ignores_text_write = ignores_text_write;
                setup(app);
            });
            write(&app, Path::Replace, &two_fixes()).unwrap();
            assert_eq!(app.text(), if ignores_text_write { TEXT } else { FIXED });
            assert_eq!(app.0.borrow().whole_writes, 1);
            assert_eq!(app.0.borrow().writes(), 1);
            // Otherwise the next key replaces a selected word.
            assert_eq!(app.0.borrow().selection, (4, 6), "setup {number}");
        }
    }

    // The selection lands on other text, so it is not written there.
    let text = "hi\n😃\nteh cat";
    let app = Fake::with(text, |app| app.hides_newlines = true);
    write(&app, Path::Replace, &edits(text, &[("teh", "the")])).unwrap();
    assert_eq!(app.text(), "hi\n😃\nthe cat");
    assert_eq!(app.0.borrow().writes(), 1);
}

#[test]
fn replaced_words_are_confirmed_by_reading_the_text() {
    let app = Fake::with(TEXT, |app| app.answers_too_late = true);
    write(&app, Path::Replace, &two_fixes()).unwrap();
    assert_eq!(app.text(), FIXED);
    assert_eq!(app.0.borrow().whole_writes, 0);

    let fixes = edits(TEXT, &[("teh", "the"), ("recieve", "receive")]);
    let app = Fake::with(TEXT, |app| app.autocorrect = Some(("receive", "Receive")));
    assert!(write(&app, Path::Replace, &fixes).is_err());
    assert!(may_have_written());
    assert_eq!(app.text(), "😃 teh cat 你好 Receive it");
    assert_eq!(app.0.borrow().whole_writes, 0);
}
