mod error;
mod fonts;
mod render_state;
mod window;
mod window_manager;

use std::collections::BTreeMap;

pub use error::Error;
pub use fonts::draws_chinese;
pub use render_state::rewrite_strip::{StripAction, StripContent};
use window_manager::{WindowManager, WindowManagerCallbacks};

use harper_core::{Document, linting::Lint};
use harper_llm::fix_all::VisibleLint;

use crate::ai_services::AiSource;
use crate::fix_all::FixAllList;
use crate::os_broker::{LintText, OsBroker, TextCursor};
use crate::rect::ActionableLint;

type PlanFixAll = Box<dyn FnMut(&str, &[VisibleLint]) -> FixAllList>;
type MatchingAiLint = Box<dyn FnMut(&str, &Lint) -> Option<AiLint>>;

/// An AI lint, and who gave it if there is more than one service.
#[derive(Debug, Clone, PartialEq)]
pub struct AiLint {
    pub lint: Lint,
    pub source: Option<AiSource>,
}

type SendChecks = Box<dyn FnMut()>;
type CancelChecks = Box<dyn FnMut()>;
type IgnoreLint = Box<dyn FnMut(&Lint, &Document)>;
type AddToDictionary = Box<dyn FnMut(&str)>;
type DisableRule = Box<dyn FnMut(&str)>;
type RefreshConfig = Box<dyn FnMut() -> bool>;
type OpenSettings = Box<dyn FnMut()>;
type StripContentAt = Box<dyn FnMut(Option<&TextCursor>) -> Option<StripContent>>;
type StripClicked = Box<dyn FnMut(&str, StripAction)>;

/// Public entry point for the screen highlighter system.
///
/// `Highlighter` delegates native window/event-loop work to the window manager. Keeping this as the
/// top-level type gives future callers one place to configure or update highlighter state without
/// depending on the windowing implementation.
pub struct Highlighter {
    window_manager: WindowManager,
}

impl Highlighter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        os_broker: impl OsBroker + 'static,
        lint_text: impl FnMut(&str, &str) -> BTreeMap<String, Vec<Lint>> + 'static,
        plan_fix_all: impl FnMut(&str, &[VisibleLint]) -> FixAllList + 'static,
        matching_ai_lint: impl FnMut(&str, &Lint) -> Option<AiLint> + 'static,
        send_checks: impl FnMut() + 'static,
        cancel_checks: impl FnMut() + 'static,
        ignore_lint: impl FnMut(&Lint, &Document) + 'static,
        add_to_dictionary: impl FnMut(&str) + 'static,
        disable_rule: impl FnMut(&str) + 'static,
        refresh_config: impl FnMut() -> bool + 'static,
        open_settings: impl FnMut() + 'static,
        strip_content: impl FnMut(Option<&TextCursor>) -> Option<StripContent> + 'static,
        strip_clicked: impl FnMut(&str, StripAction) + 'static,
    ) -> Result<Self, Error> {
        let lint_text: LintText = Box::new(lint_text);
        let plan_fix_all: PlanFixAll = Box::new(plan_fix_all);
        let matching_ai_lint: MatchingAiLint = Box::new(matching_ai_lint);
        let send_checks: SendChecks = Box::new(send_checks);
        let cancel_checks: CancelChecks = Box::new(cancel_checks);
        let ignore_lint: IgnoreLint = Box::new(ignore_lint);
        let add_to_dictionary: AddToDictionary = Box::new(add_to_dictionary);
        let disable_rule: DisableRule = Box::new(disable_rule);
        let refresh_config: RefreshConfig = Box::new(refresh_config);
        let open_settings: OpenSettings = Box::new(open_settings);
        let strip_content: StripContentAt = Box::new(strip_content);
        let strip_clicked: StripClicked = Box::new(strip_clicked);

        Ok(Self {
            window_manager: WindowManager::new(
                Box::new(os_broker),
                WindowManagerCallbacks {
                    lint_text,
                    plan_fix_all,
                    matching_ai_lint,
                    send_checks,
                    cancel_checks,
                    ignore_lint,
                    add_to_dictionary,
                    disable_rule,
                    refresh_config,
                    open_settings,
                    strip_content,
                    strip_clicked,
                },
            )?,
        })
    }

    pub fn run_window_for_each_monitor(self) -> Result<(), Error> {
        self.window_manager.run_window_for_each_monitor()
    }

    pub fn set_rects(&mut self, rects: Vec<ActionableLint>) {
        self.window_manager.set_rects(rects);
    }
}
