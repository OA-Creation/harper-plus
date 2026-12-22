//! What "Fix all" will change in the current editor, and why. The popup shows the plan before
//! anything is written.

use harper_llm::fix_all::{
    Choice, LlmState, PreviewPart, TextEdit, VisibleLint, choose_fixes, line_edits, preview,
};

/// One change of the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedChange {
    pub old: String,
    pub new: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixAllPlan {
    /// The AI check has not answered for every sentence with an error.
    Wait,
    Ready {
        /// Sorted by position, without overlaps.
        edits: Vec<TextEdit>,
        /// The changed sentences.
        sentences: Vec<Vec<PreviewPart>>,
        changes: Vec<PlannedChange>,
        /// Marked errors that no change covers, because they offer no single fix.
        left: usize,
    },
}

pub fn plan(text: &str, visible: &[VisibleLint], llm: &LlmState) -> FixAllPlan {
    let fixes = match choose_fixes(text, visible, llm) {
        Choice::Wait(_) => return FixAllPlan::Wait,
        Choice::Ready(fixes) => fixes,
    };
    let chars: Vec<char> = text.chars().collect();
    let changes = fixes
        .iter()
        .map(|fix| PlannedChange {
            old: chars[fix.edit.span.start..fix.edit.span.end]
                .iter()
                .collect(),
            new: fix.edit.text.clone(),
            reason: fix.reason.clone(),
        })
        .collect();
    let left = visible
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
        .count();
    let edits: Vec<TextEdit> = fixes.into_iter().map(|fix| fix.edit).collect();

    FixAllPlan::Ready {
        sentences: preview(text, &line_edits(text, &edits)),
        edits,
        changes,
        left,
    }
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

    #[test]
    fn lists_each_change_with_its_reason_and_counts_the_rest() {
        let marked = [
            visible("First", 0, 3, &["The"]),
            visible("Several", 4, 7, &["dog", "dig"]),
            visible("Last", 8, 12, &["runs"]),
        ];

        let FixAllPlan::Ready {
            edits,
            changes,
            left,
            sentences,
        } = plan("teh dgo runz.", &marked, &LlmState::Unavailable)
        else {
            panic!("expected a plan");
        };

        assert_eq!(edits.len(), 2);
        assert_eq!(sentences.len(), 1);
        assert_eq!(left, 1);
        assert_eq!(
            changes[0],
            PlannedChange {
                old: "teh".to_owned(),
                new: "The".to_owned(),
                reason: "Reason for First.".to_owned(),
            }
        );
        assert_eq!(changes[1].reason, "Reason for Last.");
    }

    #[test]
    fn waits_for_the_ai_check_of_a_sentence_with_an_error() {
        let llm = LlmState::Available {
            sentences: vec![harper_llm::fix_all::LlmSentence {
                span: Span::new(0, 13),
                text: "teh dog runs.".to_owned(),
                checked: false,
            }],
        };

        let marked = [visible("First", 0, 3, &["The"])];

        assert_eq!(plan("teh dog runs.", &marked, &llm), FixAllPlan::Wait);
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

        let FixAllPlan::Ready {
            edits,
            sentences,
            changes,
            left,
        } = plan(text, &marked, &llm)
        else {
            panic!("expected a plan");
        };
        let written = edits.iter().rev().fold(text.to_owned(), |text, edit| {
            harper_llm::fix_all::apply_edit(&text, edit)
        });
        let previewed: String = sentences
            .iter()
            .flatten()
            .filter_map(|part| match part {
                PreviewPart::Same(text) | PreviewPart::Inserted(text) => Some(text.as_str()),
                PreviewPart::Removed(_) => None,
            })
            .collect();
        assert_eq!(previewed, written);

        let changes = changes
            .into_iter()
            .map(|change| (change.old, change.reason))
            .collect();
        (written, changes, left)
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

        for (name, end, fix, ai, written) in [
            (
                "same span",
                7,
                "went",
                vec![(3, 7, "walked")],
                "We went too home today.",
            ),
            (
                "same edit",
                7,
                "went",
                vec![(3, 7, "went")],
                "We went too home today.",
            ),
            (
                "partial",
                7,
                "went",
                vec![(0, 7, "I go")],
                "We went too home today.",
            ),
            (
                "one local, two AI",
                11,
                "went",
                vec![(3, 7, "walked"), (8, 11, "to")],
                "We went home today.",
            ),
        ] {
            let ai = [ai, vec![(17, 20, "today")]].concat();
            let old = &text[3..end];

            assert_eq!(
                fixed(text, visible("Local", 3, end, &[fix]), &ai),
                (written.to_owned(), changes(old), 0),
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

        let FixAllPlan::Ready { changes, .. } = plan("teh dog.", &marked, &LlmState::Unavailable)
        else {
            panic!("expected a plan");
        };

        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].reason, "Reason for First.");
    }
}
