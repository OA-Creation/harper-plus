//! What "Fix all" will change in the current editor, and why. The popup shows the plan before
//! anything is written.

use harper_core::{Span, linting::LintKind};
use harper_llm::{
    LLM_ORIGIN_TAG,
    fix_all::{
        Choice, Fix, LlmState, PreviewPart, TextEdit, VisibleLint, choose_fixes, line_edits,
        preview,
    },
};

/// One change of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedChange {
    pub edit: TextEdit,
    pub old: String,
    pub reason: String,
    pub kind: LintKind,
    pub from_ai: bool,
    pub selected: bool,
    /// It came in while the list was open.
    pub arrived: bool,
    /// The span of the lint that the change comes from.
    lint: Span<char>,
    /// The lint has several fixes, and the user or the AI check chose this one.
    chosen: bool,
}

/// A sentence and its changes, sorted by position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSentence {
    span: Span<char>,
    /// The sentence with only the selected changes marked.
    pub preview: Vec<PreviewPart>,
    pub changes: Vec<PlannedChange>,
}

impl PlannedSentence {
    fn mark_changes(&mut self, text: &[char]) {
        let same = |span: std::ops::Range<usize>| PreviewPart::Same(text[span].iter().collect());
        let mut cursor = self.span.start;
        self.preview.clear();
        for change in self.changes.iter().filter(|change| change.selected) {
            let span = change.edit.span;
            self.preview.push(same(cursor..span.start));
            let edit = TextEdit {
                span: Span::new(0, span.len()),
                text: change.edit.text.clone(),
            };
            self.preview.extend(preview_one(&change.old, edit));
            cursor = span.end;
        }
        self.preview.push(same(cursor..self.span.end));
    }
}

/// How far the AI check of the text is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AiCheck {
    /// It answered for every sentence, or it is off.
    #[default]
    Done,
    /// This many sentences have no answer yet.
    Running(usize),
    Failed,
}

/// A marked error that no change covers, because it offers no single fix.
#[derive(Debug, Clone, PartialEq)]
pub struct OpenError {
    /// The sentence before the error, the error, and the rest of the sentence.
    pub sentence: [String; 3],
    pub reason: String,
    /// One lint for each fix that the user can pick.
    pub fixes: Vec<VisibleLint>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FixAllList {
    text: String,
    visible: Vec<VisibleLint>,
    /// What the user left out. A change can go away for a moment while the AI check restarts.
    left_out: Vec<TextEdit>,
    /// Lints with several fixes, with only the one that the AI check makes too.
    agreed: Vec<VisibleLint>,
    /// Where the user did not want the chosen fix.
    declined: Vec<Span<char>>,
    /// The lints of open errors for which the user picked a fix, with only that fix.
    picks: Vec<VisibleLint>,
    pub sentences: Vec<PlannedSentence>,
    pub open: Vec<OpenError>,
    pub ai: AiCheck,
}

impl FixAllList {
    /// All changes, sorted by position, without overlaps.
    pub fn changes(&self) -> impl Iterator<Item = &PlannedChange> {
        self.sentences.iter().flat_map(|sentence| &sentence.changes)
    }

    pub fn selected_edits(&self) -> Vec<TextEdit> {
        self.changes()
            .filter(|change| change.selected)
            .map(|change| change.edit.clone())
            .collect()
    }

    /// Selects or leaves out one change. A chosen fix that is left out becomes a choice again.
    pub fn toggle(&mut self, sentence: usize, change: usize) {
        let sentence = &mut self.sentences[sentence];
        let change = &mut sentence.changes[change];
        if change.selected && change.chosen {
            let lint = change.lint;
            self.picks.retain(|pick| pick.lint.span != lint);
            self.declined.push(lint);
            self.rebuild(false);
            return;
        }
        change.selected = !change.selected;
        if change.selected {
            self.left_out.retain(|edit| *edit != change.edit);
        } else {
            self.left_out.push(change.edit.clone());
        }
        sentence.mark_changes(&self.text.chars().collect::<Vec<_>>());
    }

    pub fn select_all(&mut self, selected: bool) {
        let text: Vec<char> = self.text.chars().collect();
        if selected {
            self.left_out.clear();
        }
        for sentence in &mut self.sentences {
            for change in &mut sentence.changes {
                change.selected = selected;
                if !selected && !self.left_out.contains(&change.edit) {
                    self.left_out.push(change.edit.clone());
                }
            }
            sentence.mark_changes(&text);
        }
    }

    /// Turns an open error into a change.
    pub fn pick(&mut self, open: usize, fix: usize) {
        let pick = self.open[open].fixes[fix].clone();
        for picked in fixes(&self.text, std::slice::from_ref(&pick)) {
            self.left_out.retain(|edit| *edit != picked.edit);
        }
        self.picks.push(pick);
        self.rebuild(false);
    }

    /// Takes the errors of a `newer` list of the same text. Keeps what the user picked and left
    /// out, and marks the changes that were not there before.
    pub fn update(&mut self, newer: Self) {
        self.visible = newer.visible;
        self.agreed = newer.agreed;
        self.ai = newer.ai;
        self.rebuild(true);
    }

    fn rebuild(&mut self, arriving: bool) {
        let before: Vec<PlannedChange> = self.changes().cloned().collect();
        let visible: Vec<VisibleLint> = self
            .visible
            .iter()
            .filter_map(|visible| {
                let span = visible.lint.span;
                let same = |other: &&VisibleLint| {
                    other.rule_name == visible.rule_name && other.lint.span == span
                };
                if let Some(pick) = self.picks.iter().find(same) {
                    return Some(pick.clone());
                }
                // Nothing else changes what the user picked.
                if self
                    .picks
                    .iter()
                    .any(|pick| pick.lint.span.overlaps_with(span))
                {
                    return None;
                }
                let declined = self.declined.iter().any(|other| other.overlaps_with(span));
                let agreed = self.agreed.iter().find(same).filter(|_| !declined);
                Some(agreed.unwrap_or(visible).clone())
            })
            .collect();
        // Where the user did not want the chosen fix, no other one takes its place by itself.
        let wanted: Vec<VisibleLint> = visible
            .iter()
            .filter(|visible| {
                let span = visible.lint.span;
                self.picks.contains(visible)
                    || !self.declined.iter().any(|other| other.overlaps_with(span))
            })
            .cloned()
            .collect();
        let fixes = fixes(&self.text, &wanted);
        let chars: Vec<char> = self.text.chars().collect();

        self.open = visible
            .iter()
            .filter(|visible| {
                let lint = visible.lint.span;
                !fixes.iter().any(|fix| {
                    let edit = fix.edit.span;
                    fix.settles.contains(&lint)
                        || edit.overlaps_with(lint)
                        || edit.is_empty() && (lint.start..=lint.end).contains(&edit.start)
                })
            })
            .map(|visible| open_error(&self.text, &chars, visible))
            .collect();

        self.sentences.clear();
        for fix in fixes {
            // The first settled span is the one of the lint that the fix comes from.
            let source = visible.iter().find(|visible| {
                fix.settles.first() == Some(&visible.lint.span)
                    && visible.lint.message == fix.reason
                    && visible.lint.suggestions.len() == 1
            });
            let selected = !self.left_out.contains(&fix.edit);
            let known = before.iter().find(|change| change.edit == fix.edit);
            let change = PlannedChange {
                old: chars[fix.edit.span.start..fix.edit.span.end]
                    .iter()
                    .collect(),
                lint: fix.settles[0],
                chosen: source.is_some_and(|source| {
                    self.picks.contains(source) || self.agreed.contains(source)
                }),
                edit: fix.edit,
                reason: fix.reason,
                kind: source.map_or(LintKind::Miscellaneous, |source| source.lint.lint_kind),
                from_ai: source.is_some_and(|source| source.rule_name == LLM_ORIGIN_TAG),
                selected,
                arrived: known.map_or(arriving, |change| change.arrived),
            };
            let span = sentence_span(&self.text, change.edit.span);
            match self.sentences.last_mut() {
                Some(last) if span.start < last.span.end || span == last.span => {
                    last.span.end = last.span.end.max(span.end);
                    last.changes.push(change);
                }
                _ => self.sentences.push(PlannedSentence {
                    span,
                    preview: Vec::new(),
                    changes: vec![change],
                }),
            }
        }
        for sentence in &mut self.sentences {
            sentence.mark_changes(&chars);
        }
    }
}

/// Lists what is known now. `agreed` has the lints with several fixes of which the AI check makes
/// one too, with only that fix. `ai_failed` says that the AI check of `text` stopped with an error.
pub fn plan(
    text: &str,
    visible: &[VisibleLint],
    agreed: Vec<VisibleLint>,
    llm: &LlmState,
    ai_failed: bool,
) -> FixAllList {
    let (visible, unchecked) = match llm {
        // An AI lint that is still marked is out of date.
        LlmState::Unavailable => (
            visible
                .iter()
                .filter(|visible| visible.rule_name != LLM_ORIGIN_TAG)
                .cloned()
                .collect(),
            0,
        ),
        LlmState::Available { sentences } => (
            visible.to_vec(),
            sentences
                .iter()
                .filter(|sentence| !sentence.checked)
                .count(),
        ),
    };
    let mut list = FixAllList {
        text: text.to_owned(),
        visible,
        agreed,
        ai: match unchecked {
            _ if ai_failed => AiCheck::Failed,
            0 => AiCheck::Done,
            _ => AiCheck::Running(unchecked),
        },
        ..FixAllList::default()
    };
    list.rebuild(false);
    list
}

/// The fixes of the `visible` lints. Without sentences there is no answer to wait for.
fn fixes(text: &str, visible: &[VisibleLint]) -> Vec<Fix> {
    let llm = LlmState::Available {
        sentences: Vec::new(),
    };
    match choose_fixes(text, visible, &llm) {
        Choice::Ready(fixes) => fixes,
        Choice::Wait(_) => Vec::new(),
    }
}

fn open_error(text: &str, chars: &[char], visible: &VisibleLint) -> OpenError {
    let error = visible.lint.span;
    let sentence = sentence_span(text, error);
    let part = |start: usize, end: usize| chars[start..end].iter().collect();
    OpenError {
        sentence: [
            part(sentence.start, error.start),
            part(error.start, error.end),
            part(error.end, sentence.end),
        ],
        reason: visible.lint.message.clone(),
        fixes: visible
            .lint
            .suggestions
            .iter()
            .map(|suggestion| {
                let mut fix = visible.clone();
                fix.lint.suggestions = vec![suggestion.clone()];
                fix
            })
            // Some edits are never made, for example across lines.
            .filter(|fix| !fixes(text, std::slice::from_ref(fix)).is_empty())
            .collect(),
    }
}

fn preview_one(text: &str, edit: TextEdit) -> Vec<PreviewPart> {
    preview(text, &line_edits(text, &[edit])).concat()
}

/// The sentence that the preview shows for an edit of `span`.
fn sentence_span(text: &str, span: Span<char>) -> Span<char> {
    // The replacement shares no word with the text, so all of `span` counts as removed.
    let edit = TextEdit {
        span,
        text: "\0".to_owned(),
    };
    let parts = preview_one(text, edit);
    let before = match parts.first() {
        Some(PreviewPart::Same(same)) => same.chars().count(),
        _ => 0,
    };
    let length: usize = parts
        .iter()
        .map(|part| match part {
            PreviewPart::Same(text) | PreviewPart::Removed(text) => text.chars().count(),
            PreviewPart::Inserted(_) => 0,
        })
        .sum();
    let start = span.start - before;
    Span::new(start, start + length)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use harper_core::{
        Span,
        linting::{Lint, Suggestion},
    };

    use super::*;
    use crate::llm_worker::merge_llm_lints;
    use harper_llm::LLM_ORIGIN_TAG;

    fn visible(rule_name: &str, start: usize, end: usize, fixes: &[&str]) -> VisibleLint {
        VisibleLint {
            rule_name: rule_name.to_owned(),
            lint: Lint {
                span: Span::new(start, end),
                suggestions: fixes
                    .iter()
                    .map(|fix| Suggestion::ReplaceWith(fix.chars().collect()))
                    .collect(),
                message: format!("Reason for {rule_name}."),
                ..Lint::default()
            },
        }
    }

    fn list(text: &str, marked: &[VisibleLint], llm: &LlmState) -> FixAllList {
        plan(text, marked, Vec::new(), llm, false)
    }

    /// The marked sentence, with "[old|new]" for each change.
    fn marked_text(sentence: &PlannedSentence) -> String {
        sentence
            .preview
            .iter()
            .map(|part| match part {
                PreviewPart::Same(text) => text.clone(),
                PreviewPart::Removed(text) => format!("[{text}|"),
                PreviewPart::Inserted(text) => format!("{text}]"),
            })
            .collect()
    }

    #[test]
    fn groups_changes_by_sentence_and_leaves_out_the_unselected_ones() {
        let text = "好的 teh dog. All good.\nHe runz to teh shop.";
        let start = |old: &str| text[..text.rfind(old).unwrap()].chars().count();
        let at = |rule: &str, start: usize, old: &str, new: &str| {
            visible(rule, start, start + old.len(), &[new])
        };
        let marked = [
            at("First", 3, "teh", "the"),
            at(LLM_ORIGIN_TAG, start("runz"), "runz", "runs"),
            at("Last", start("teh"), "teh", "the"),
        ];
        let llm = LlmState::Available { sentences: vec![] };
        let mut list = list(text, &marked, &llm);

        let shown = |list: &FixAllList| list.sentences.iter().map(marked_text).collect::<Vec<_>>();
        assert_eq!(
            shown(&list),
            ["好的 [teh|the] dog.", "He [runz|runs] to [teh|the] shop."]
        );
        let from_ai: Vec<bool> = list.changes().map(|change| change.from_ai).collect();
        assert_eq!(from_ai, [false, true, false]);

        list.toggle(1, 0);
        assert_eq!(shown(&list)[1], "He runz to [teh|the] shop.");
        let edits = list.selected_edits();
        assert_eq!(edits.len(), 2);
        assert_eq!(edits[1].span.start, start("teh"));

        list.select_all(false);
        assert_eq!(shown(&list), ["好的 teh dog.", "He runz to teh shop."]);
        assert!(list.selected_edits().is_empty());

        list.select_all(true);
        assert_eq!(list.selected_edits().len(), 3);
    }

    #[test]
    fn lists_each_change_with_its_reason_and_counts_the_rest() {
        let marked = [
            visible("First", 0, 3, &["The"]),
            visible("Several", 4, 7, &["dog", "dig"]),
            visible("Last", 8, 12, &["runs"]),
        ];

        let list = list("teh dgo runz.", &marked, &LlmState::Unavailable);

        assert_eq!(list.selected_edits().len(), 2);
        assert_eq!(list.sentences.len(), 1);
        assert_eq!(list.open.len(), 1);
        let changes: Vec<_> = list.changes().collect();
        assert_eq!(
            *changes[0],
            PlannedChange {
                edit: TextEdit {
                    span: Span::new(0, 3),
                    text: "The".to_owned(),
                },
                old: "teh".to_owned(),
                reason: "Reason for First.".to_owned(),
                kind: LintKind::Miscellaneous,
                from_ai: false,
                selected: true,
                arrived: false,
                lint: Span::new(0, 3),
                chosen: false,
            }
        );
        assert_eq!(changes[1].reason, "Reason for Last.");
    }

    fn answers(checked: &[bool]) -> LlmState {
        LlmState::Available {
            sentences: checked
                .iter()
                .map(|&checked| harper_llm::fix_all::LlmSentence {
                    span: Span::new(0, 13),
                    text: "teh dog runz.".to_owned(),
                    checked,
                })
                .collect(),
        }
    }

    #[test]
    fn answers_that_arrive_keep_what_the_user_chose() {
        let text = "teh dog runz to a tabel.";
        let several = visible("Several", 18, 23, &["table", "label"]);
        let mut marked = vec![visible("First", 0, 3, &["The"]), several];
        let mut list = list(text, &marked, &answers(&[false, false]));
        assert_eq!(list.ai, AiCheck::Running(2));
        list.toggle(0, 0);
        // An AI check that restarts takes its lints back for a moment.
        let open = list.clone();
        list.update(plan(text, &[], vec![], &answers(&[false, false]), false));
        assert_eq!(list.changes().count(), 0);
        list.select_all(false);
        list.update(plan(
            text,
            &marked,
            vec![],
            &answers(&[false, false]),
            false,
        ));
        assert!(list.selected_edits().is_empty());
        list = open;
        list.pick(0, 1);

        marked.insert(0, visible(LLM_ORIGIN_TAG, 8, 12, &["runs"]));
        // The AI check makes the change that the user did not pick, also for another rule.
        let agreed = vec![
            visible("Several", 18, 23, &["table"]),
            visible("Other", 18, 23, &["table"]),
        ];
        marked.insert(0, visible("Other", 18, 23, &["table", "tabla"]));
        let newer = plan(text, &marked, agreed, &answers(&[true, true]), false);
        list.update(newer.clone());

        assert_eq!(list.ai, AiCheck::Done);
        assert!(list.open.is_empty());
        let changes: Vec<_> = list
            .changes()
            .map(|change| (change.edit.text.as_str(), change.selected, change.arrived))
            .collect();
        assert_eq!(
            changes,
            [
                ("The", false, false),
                ("runs", true, true),
                ("label", true, false)
            ]
        );
        let before = list.clone();
        list.update(newer.clone());
        assert_eq!(list, before);

        list.toggle(0, 2);
        assert_eq!(list.open.len(), 2);
        assert_eq!(list.selected_edits().len(), 1);
        list.update(newer);
        assert_eq!(list.open.len(), 2);
    }

    #[test]
    fn a_picked_fix_that_is_left_out_can_be_picked_again() {
        let marked = [visible("Several", 10, 15, &["table", "table\n", "label"])];
        let mut list = list("Go. See a tabel now.\nNext.", &marked, &answers(&[]));
        assert!(list.selected_edits().is_empty());
        assert_eq!(list.open[0].fixes.len(), 2);

        list.pick(0, 1);
        assert_eq!(list.selected_edits()[0].text, "label");
        assert!(list.open.is_empty());

        list.select_all(false);
        list.toggle(0, 0);
        assert_eq!(list.selected_edits().len(), 1);

        list.toggle(0, 0);
        assert!(list.sentences.is_empty());
        assert_eq!(list.open[0].fixes.len(), 2);

        // A fix that the AI check chose works the same way.
        let agreed = vec![visible("Several", 10, 15, &["table"])];
        let mut list = plan(
            "Go. See a tabel now.",
            &marked,
            agreed,
            &answers(&[]),
            false,
        );
        assert_eq!(list.selected_edits()[0].text, "table");
        list.toggle(0, 0);
        assert_eq!(list.open[0].fixes.len(), 2);

        // No single fix of another rule for the same word takes its place.
        for other in ["table", "tabla"] {
            let marked = [marked[0].clone(), visible("Other", 10, 15, &[other])];
            let agreed = vec![visible("Several", 10, 15, &["table"])];
            let mut list = plan(
                "Go. See a tabel now.",
                &marked,
                agreed,
                &answers(&[]),
                false,
            );
            list.toggle(0, 0);
            assert!(list.sentences.is_empty());
            assert_eq!(list.open.len(), 2);
            list.pick(0, 1);
            assert_eq!(list.selected_edits()[0].text, "label");
            assert!(list.open.is_empty());
        }

        // A fix that inserts can be picked again after it was left out.
        let mut insert = visible("Several", 10, 15, &["table"]);
        insert
            .lint
            .suggestions
            .push(Suggestion::InsertAfter(vec!['s']));
        let mut list = self::list("Go. See a tabel now.", &[insert], &answers(&[]));
        list.pick(0, 1);
        list.select_all(false);
        list.declined.push(Span::new(10, 15));
        list.picks.clear();
        list.rebuild(false);
        list.pick(0, 1);
        assert_eq!(list.selected_edits()[0].text, "s");

        // An error that spans lines and has no fix.
        let text = "This goes on\nand on. Next.";
        let list = self::list(text, &[visible("None", 5, 19, &[])], &answers(&[]));
        assert_eq!(list.open[0].sentence.concat(), "This goes on\nand on.");
        assert!(list.open[0].fixes.is_empty());
    }

    #[test]
    fn a_failed_ai_check_is_reported() {
        let marked = [visible("First", 0, 3, &["The"])];
        let list = plan("teh dog runz.", &marked, vec![], &answers(&[true]), true);
        assert_eq!(list.ai, AiCheck::Failed);
        assert_eq!(list.selected_edits().len(), 1);
    }

    /// Merges the lints as the overlay does, plans "Fix all" and returns the text after the
    /// edits, the old text and reason of each change, and the number of errors left.
    fn fixed(
        text: &str,
        local: VisibleLint,
        ai: &[(usize, usize, &str)],
    ) -> (String, Vec<(String, String)>, usize) {
        let mut organized = BTreeMap::from([(local.rule_name, vec![local.lint])]);
        let ai = ai
            .iter()
            .map(|&(start, end, fix)| visible(LLM_ORIGIN_TAG, start, end, &[fix]).lint)
            .collect();
        merge_llm_lints(&mut organized, ai);
        let marked: Vec<VisibleLint> = organized
            .into_iter()
            .flat_map(|(rule_name, lints)| {
                lints.into_iter().map(move |lint| VisibleLint {
                    rule_name: rule_name.clone(),
                    lint,
                })
            })
            .collect();
        let llm = LlmState::Available {
            sentences: vec![harper_llm::fix_all::LlmSentence {
                span: Span::new(0, text.chars().count()),
                text: text.to_owned(),
                checked: true,
            }],
        };

        let list = list(text, &marked, &llm);
        let edits = list.selected_edits();
        let written = edits.iter().rev().fold(text.to_owned(), |text, edit| {
            harper_llm::fix_all::apply_edit(&text, edit)
        });
        let previewed: String = list
            .sentences
            .iter()
            .flat_map(|sentence| &sentence.preview)
            .filter_map(|part| match part {
                PreviewPart::Same(text) | PreviewPart::Inserted(text) => Some(text.as_str()),
                PreviewPart::Removed(_) => None,
            })
            .collect();
        assert_eq!(previewed, written);

        let changes = list
            .changes()
            .map(|change| (change.old.clone(), change.reason.clone()))
            .collect();
        (written, changes, list.open.len())
    }

    #[test]
    fn a_local_fix_wins_over_every_ai_fix_that_it_overlaps() {
        let text = "We goed too home now.";
        let changes = |old: &str| {
            vec![
                (old.to_owned(), "Reason for Local.".to_owned()),
                ("now".to_owned(), "Reason for Llm.".to_owned()),
            ]
        };

        for (name, end, ai) in [
            ("same span", 7, vec![(3, 7, "walked")]),
            ("same edit", 7, vec![(3, 7, "went")]),
            ("partial", 7, vec![(0, 7, "I go")]),
            (
                "one local, two AI",
                11,
                vec![(3, 7, "walked"), (8, 11, "to")],
            ),
        ] {
            let ai = [ai, vec![(17, 20, "today")]].concat();
            let written = format!("We went{}today.", &text[end..17]);

            assert_eq!(
                fixed(text, visible("Local", 3, end, &["went"]), &ai),
                (written, changes(&text[3..end]), 0),
                "{name}"
            );
        }
    }

    #[test]
    fn an_ai_fix_does_not_replace_a_local_choice() {
        let local = visible("Local", 3, 7, &["went", "goes"]);

        let (written, changes, left) = fixed(
            "We goed home now.",
            local,
            &[(3, 7, "went"), (13, 16, "today")],
        );

        assert_eq!(written, "We goed home today.");
        assert_eq!(changes.len(), 1);
        assert_eq!(left, 1);
    }

    #[test]
    fn a_missing_word_that_both_checks_insert_is_one_change() {
        let mut local = visible("Local", 2, 6, &[]);
        local.lint.suggestions = vec![Suggestion::InsertAfter(" to".chars().collect())];

        let (written, changes, left) = fixed("I want go home.", local, &[(7, 9, "to go")]);

        assert_eq!(written, "I want to go home.");
        assert_eq!(changes, [(String::new(), "Reason for Local.".to_owned())]);
        assert_eq!(left, 0);
    }

    #[test]
    fn the_reason_belongs_to_the_lint_that_was_chosen() {
        let mut later = visible("Later", 0, 3, &["The"]);
        later.lint.priority = 200;
        let marked = [
            visible("Several", 0, 3, &["The", "Ten"]),
            later,
            visible("First", 0, 3, &["The"]),
        ];

        let list = list("teh dog.", &marked, &LlmState::Unavailable);
        let changes: Vec<_> = list.changes().collect();

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].reason, "Reason for First.");
    }
}
