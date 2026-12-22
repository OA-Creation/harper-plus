//! What "Fix all" will change in the current editor, and why. The popup shows the plan before
//! anything is written.

use harper_core::linting::Lint;
use harper_llm::fix_all::{
    Choice, LlmState, PreviewPart, TextEdit, VisibleLint, choose_fixes, line_edits, preview,
    suggestion_edit,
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
    let edits = match choose_fixes(text, visible, llm) {
        Choice::Wait(_) => return FixAllPlan::Wait,
        Choice::Ready(edits) => edits,
    };
    let ai_lints: &[Lint] = match llm {
        LlmState::Unavailable => &[],
        LlmState::Available { lints, .. } => lints,
    };
    let chars: Vec<char> = text.chars().collect();
    let changes = edits
        .iter()
        .map(|edit| {
            // The AI fix wins over a local fix, so its reason does too.
            let reason = ai_lints
                .iter()
                .chain(visible.iter().map(|visible| &visible.lint))
                .find(|lint| {
                    lint.suggestions
                        .first()
                        .is_some_and(|fix| suggestion_edit(lint.span, fix) == *edit)
                })
                .map_or_else(String::new, |lint| lint.message.clone());
            PlannedChange {
                old: chars[edit.span.start..edit.span.end].iter().collect(),
                new: edit.text.clone(),
                reason,
            }
        })
        .collect();
    let left = visible
        .iter()
        .filter(|visible| {
            let lint = visible.lint.span;
            !edits.iter().any(|edit| {
                edit.span.overlaps_with(lint)
                    || edit.span.is_empty() && (lint.start..=lint.end).contains(&edit.span.start)
            })
        })
        .count();

    FixAllPlan::Ready {
        sentences: preview(text, &line_edits(text, &edits)),
        edits,
        changes,
        left,
    }
}

#[cfg(test)]
mod tests {
    use harper_core::{
        Span,
        linting::{Lint, Suggestion},
    };

    use super::*;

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
            lints: Vec::new(),
        };

        let marked = [visible("First", 0, 3, &["The"])];

        assert_eq!(plan("teh dog runs.", &marked, &llm), FixAllPlan::Wait);
    }
}
