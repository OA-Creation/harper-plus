mod draw_highlight;
mod fix_all_card;
mod popup_layout;
mod render_lint_card;
pub mod rewrite_strip;
pub mod strip_place;
mod tips;

use std::time::Instant;

use egui_commonmark::CommonMarkCache;
use harper_core::{Document, linting::LintKind};
use harper_llm::{
    LLM_ORIGIN_TAG,
    fix_all::{TextEdit, VisibleLint},
};

use self::{
    draw_highlight::draw_highlight,
    fix_all_card::{FixAllAction, render_fix_all_card},
    popup_layout::{PopupLayout, approach},
    render_lint_card::{
        FIRST_ROW_OFFSET, LintCardAction, TipLayout, popup_layout_for_lint, render_lint_card,
        row_count, sidebar_target,
    },
    rewrite_strip::{Strip, StripAction, StripContent, StripState},
    strip_place::StripPlace,
};
use super::{
    AddToDictionary, AiLint, DisableRule, IgnoreLint, MatchingAiLint, OpenSettings, PlanFixAll,
    StripClicked,
};
#[cfg(any(target_os = "macos", test))]
use crate::write_back::pending::WriteFailure;
use crate::{
    fix_all::FixAllList,
    lint_kind_color::lint_kind_color,
    os_broker::SentenceWriter,
    rect::{ActionableLint, Rect},
    rule_chinese::{message_with_chinese, rule_chinese},
    ui_text::tr,
};

const APPLY_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// A lint marker, popup, or empty overlay region found during cursor hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Lint(usize),
    Popup,
    None,
}

/// Stores highlighter-specific drawing state and renders it into an egui frame.
///
/// `Window` owns the native window and GPU plumbing; `RenderState` owns the content we want to draw
/// into that plumbing. This keeps future highlight rectangles, styling, and animation state out of
/// the platform/rendering infrastructure.
pub struct RenderState {
    /// Last successful accessibility read, retained when a later read fails.
    last_lints: Option<Vec<ActionableLint>>,
    retained_marks: Vec<crate::rect::PositionedLint>,
    failed_at: Option<Instant>,

    /// Index of the lint whose suggestion popup is currently visible.
    highlighted_lint: Option<usize>,

    /// Index of the suggestion row that the user hovered last in the visible popup.
    shown_suggestion: Option<usize>,

    /// The tip chosen when this popup opened. `None` is a retained decision not to show a tip,
    /// not a request to reroll on the next frame; `highlighted_lint` identifies the session.
    current_tip: Option<&'static str>,

    /// The AI lint that makes the same change as the local lint of the open popup, which shows its
    /// reason too.
    ai_lint: Option<AiLint>,

    /// Actual card bounds from the owning window, translated into screen coordinates.
    rendered_popup: Option<PopupLayout>,

    /// The "Fix all" preview, which replaces the suggestion cards of the open popup.
    fix_all: Option<FixAllList>,
    /// When the preview opened or got new content, and how many have opened.
    fix_all_opened: (Instant, u64),

    /// The flyout card's drawn offset from the list card's top, in points.
    current_sidebar_position: f32,

    /// When `render` last ran, used to move the sidebar at a speed that follows real time.
    last_render: Option<Instant>,
    #[cfg(any(target_os = "macos", test))]
    write_warning_until: Option<(Instant, WriteFailure)>,

    /// A write warning that no window has drawn yet, for example because the overlay is hidden.
    #[cfg(any(target_os = "macos", test))]
    write_warning_pending: Option<WriteFailure>,

    /// Cache for markdown-rendered lint messages so popup redraws do not repeatedly rebuild markdown
    /// resources from scratch.
    markdown_cache: CommonMarkCache,

    /// Called when the user dismisses a lint so app-level ignored-lint state can be updated.
    ignore_lint: IgnoreLint,

    /// Called when the user adds a spelling lint's source text to the local dictionary.
    add_to_dictionary: AddToDictionary,

    /// Called when the user disables the rule that produced the selected lint.
    disable_rule: DisableRule,

    open_settings: OpenSettings,

    plan_fix_all: PlanFixAll,

    matching_ai_lint: MatchingAiLint,

    /// The other versions of the sentence at the cursor, as of the last read.
    strip: Option<Strip>,
    strip_state: StripState,
    /// Writes into the text that the strip belongs to.
    sentence_writer: Option<SentenceWriter>,
    /// The app and the version that is being written.
    replacing: Option<(String, String)>,
    /// Where the strip was drawn last, in screen coordinates.
    strip_bounds: Option<egui::Rect>,
    strip_clicked: StripClicked,
}

impl RenderState {
    /// Creates render state through `set_lints` so initial lint data gets the same stale-popup guard
    /// used by later accessibility refreshes.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rects: Vec<ActionableLint>,
        ignore_lint: IgnoreLint,
        add_to_dictionary: AddToDictionary,
        disable_rule: DisableRule,
        open_settings: OpenSettings,
        plan_fix_all: PlanFixAll,
        matching_ai_lint: MatchingAiLint,
        strip_clicked: StripClicked,
    ) -> Self {
        let mut state = Self {
            last_lints: None,
            retained_marks: Vec::new(),
            failed_at: None,
            highlighted_lint: None,
            shown_suggestion: None,
            current_tip: None,
            ai_lint: None,
            rendered_popup: None,
            fix_all: None,
            fix_all_opened: (Instant::now(), 0),
            current_sidebar_position: FIRST_ROW_OFFSET,
            last_render: None,
            #[cfg(any(target_os = "macos", test))]
            write_warning_until: None,
            #[cfg(any(target_os = "macos", test))]
            write_warning_pending: None,
            markdown_cache: CommonMarkCache::default(),
            ignore_lint,
            add_to_dictionary,
            disable_rule,
            open_settings,
            plan_fix_all,
            matching_ai_lint,
            strip: None,
            strip_state: StripState::default(),
            sentence_writer: None,
            replacing: None,
            strip_bounds: None,
            strip_clicked,
        };
        state.set_lints(rects);
        state
    }

    /// Saves successful accessibility reads while retaining the previous lints after a failed read.
    ///
    /// Preserves the tip through geometry-only refreshes, but closes the popup if no lint
    /// has the same rule, span, and source text any more. Forget the shown suggestion when the
    /// refreshed lint has fewer rows. Conservatively closing on source changes prevents a popup
    /// (and its tip) from silently moving to another occurrence after an edit or lint reordering.
    ///
    /// Returns whether the display needs repainting. Compare data rather than callbacks: even an
    /// identical display must receive fresh suggestion actions targeting the latest OS element.
    pub fn set_lints(&mut self, lints: Vec<ActionableLint>) -> bool {
        let changed = !self.retained_marks.is_empty() || !same_lint_display(self.lints(), &lints);
        self.retained_marks.clear();
        self.failed_at = None;
        if changed {
            self.invalidate_popup_bounds();
        }
        let popup_before = (self.highlighted_lint, self.shown_suggestion);
        // Lints are sorted by rule name, so AI lints that arrive can move the others.
        let same_lint = self.highlighted_lint.and_then(|index| {
            let old = self.lints().get(index)?;
            std::iter::once(index).chain(0..lints.len()).find(|index| {
                lints.get(*index).is_some_and(|new| {
                    old.rule_name == new.rule_name
                        && old.lint.span == new.lint.span
                        && old.source_text == new.source_text
                })
            })
        });
        if same_lint.is_none() {
            self.close_popup();
        }
        self.highlighted_lint = same_lint;
        self.last_lints = Some(lints);

        let row_count = self
            .highlighted_lint
            .and_then(|index| self.lints().get(index))
            .map(|positioned_lint| row_count(&positioned_lint.lint));
        self.shown_suggestion = self
            .shown_suggestion
            .filter(|index| row_count.is_some_and(|row_count| *index < row_count));
        let new_ai_lint = self.update_ai_lint();
        let new_fixes = self.update_fix_all();

        changed
            || new_ai_lint
            || new_fixes
            || popup_before != (self.highlighted_lint, self.shown_suggestion)
    }

    /// Replaces the strip with the one of the latest read. Returns whether it needs repainting.
    pub fn set_strip(&mut self, strip: Option<Strip>, writer: Option<SentenceWriter>) -> bool {
        self.sentence_writer = writer.filter(|_| strip.is_some());
        let changed = self.strip != strip;
        if changed {
            self.strip_bounds = None;
            self.strip = strip;
        }
        changed
    }

    /// Whether an open strip can be seen at `place`. Its versions are not worth a request otherwise.
    pub fn has_room_for_strip(&self, place: &StripPlace, screen_rects: &[egui::Rect]) -> bool {
        let screen = nearest_window(screen_rects, place.line.center())
            .map_or(place.window, |window| screen_rects[window]);
        rewrite_strip::has_room(place, screen, &self.popup_cards())
    }

    fn popup_cards(&self) -> Vec<egui::Rect> {
        self.rendered_popup
            .map_or(Vec::new(), |popup| vec![popup.list, popup.flyout])
    }

    #[cfg(target_os = "macos")]
    pub fn has_strip(&self) -> bool {
        self.strip.is_some()
    }

    /// Looks up the AI lint for the open popup, which can arrive while it is open. Returns whether
    /// it changed.
    fn update_ai_lint(&mut self) -> bool {
        let ai_lint = self
            .highlighted_lint
            .and_then(|index| self.last_lints.as_ref()?.get(index))
            .and_then(|item| (self.matching_ai_lint)(&item.source_text, &item.lint));
        let changed = self.ai_lint != ai_lint;
        self.ai_lint = ai_lint;
        changed
    }

    /// Adds what the AI check found since "Fix all" opened. Returns whether the list changed.
    fn update_fix_all(&mut self) -> bool {
        let Some(index) = self.highlighted_lint.filter(|_| self.fix_all.is_some()) else {
            return false;
        };
        let newer = self.plan_for(index);
        let Some(list) = &mut self.fix_all else {
            return false;
        };
        let before = list.clone();
        list.update(newer);
        let changed = *list != before;
        if changed {
            self.fix_all_opened.0 = Instant::now();
        }
        changed
    }

    // Keep paint only across brief AX failures. Drop every callback and hit region immediately.
    #[cfg(any(target_os = "macos", test))]
    pub fn read_failed(&mut self, now: Instant) -> bool {
        let first = *self.failed_at.get_or_insert(now);
        if now.duration_since(first) >= std::time::Duration::from_millis(150) {
            return !std::mem::take(&mut self.retained_marks).is_empty();
        }
        let Some(lints) = self.last_lints.take() else {
            return false;
        };
        let repaint = self.highlighted_lint.is_some();
        self.close_popup();
        self.retained_marks = lints
            .into_iter()
            .map(|item| crate::rect::PositionedLint::new(item.rect, item.lint))
            .collect();
        repaint
    }

    fn lints(&self) -> &[ActionableLint] {
        self.last_lints.as_deref().unwrap_or_default()
    }

    /// Updates which lint owns the suggestion popup without exposing render-state internals.
    ///
    /// Window/input code decides what the user interacted with, while `RenderState` owns the popup
    /// selection. Filtering invalid indexes here keeps stale cursor state from selecting a lint that
    /// disappeared after the latest accessibility read.
    ///
    /// Like the Chrome extension, each new selection starts again from the first suggestion row
    /// and makes one tip decision. Clicking the already-open lint does not reroll its tip.
    pub fn set_highlighted_lint(&mut self, highlighted_lint: Option<usize>) {
        self.open_popup(highlighted_lint, || {
            tips::choose_tip(&mut fastrand::Rng::new())
        });
    }

    /// Applies a popup transition, invoking the supplied selector only for a new valid session.
    fn open_popup(
        &mut self,
        highlighted_lint: Option<usize>,
        choose_tip: impl FnOnce() -> Option<&'static str>,
    ) {
        let highlighted_lint = highlighted_lint.filter(|index| *index < self.lints().len());
        if highlighted_lint.is_none() {
            self.close_popup();
            return;
        }
        if self.highlighted_lint != highlighted_lint {
            // Some tips describe local checking and disabling rules, which AI fixes do not have.
            let from_ai = highlighted_lint
                .is_some_and(|index| self.lints()[index].rule_name == LLM_ORIGIN_TAG);
            self.current_tip = if from_ai { None } else { choose_tip() };
        }
        self.invalidate_popup_bounds();
        self.fix_all = None;
        self.highlighted_lint = highlighted_lint;
        self.update_ai_lint();
        self.shown_suggestion = None;
        self.current_sidebar_position = FIRST_ROW_OFFSET;
        self.last_render = None;
    }

    /// Clears all popup-session state, including a selected tip, for every close path.
    pub fn close_popup(&mut self) {
        self.invalidate_popup_bounds();
        self.highlighted_lint = None;
        self.shown_suggestion = None;
        self.current_tip = None;
        self.ai_lint = None;
        self.fix_all = None;
        self.current_sidebar_position = FIRST_ROW_OFFSET;
    }

    /// Checks if a given position touches a hit target.
    pub fn hit_target_at_pos(&self, pos: egui::Pos2) -> HitTarget {
        if self
            .popup_layout()
            .is_some_and(|layout| layout.contains(pos))
            || self.strip_bounds.is_some_and(|bounds| bounds.contains(pos))
        {
            return HitTarget::Popup;
        }

        // The padding of one mark can reach into the next line, and the mark of an error that
        // wraps covers other errors. The closest and then smallest mark is the one meant.
        self.lints()
            .iter()
            .enumerate()
            .filter(|(_, lint)| rect_bounds(&lint.rect.with_friendly_padding()).contains(pos))
            .map(|(index, lint)| {
                let bounds = rect_bounds(&lint.rect);
                (index, bounds.distance_sq_to_pos(pos), bounds.area())
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
            .map_or(HitTarget::None, |(index, ..)| HitTarget::Lint(index))
    }

    /// Invalidates native hit regions before changed geometry is painted.
    pub fn invalidate_bounds(&mut self) {
        self.invalidate_popup_bounds();
        self.strip_bounds = None;
    }

    fn invalidate_popup_bounds(&mut self) {
        self.rendered_popup = None;
    }

    /// Returns the visible card bounds from the most recent owner frame, not maximum layout sizes.
    pub fn popup_layout(&self) -> Option<PopupLayout> {
        self.rendered_popup
    }

    /// Plans "Fix all" for the text of the lint at `index` and shows the preview.
    fn preview_fix_all(&mut self, index: usize) {
        self.fix_all = Some(self.plan_for(index));
        self.fix_all_opened = (Instant::now(), self.fix_all_opened.1 + 1);
        self.invalidate_popup_bounds();
    }

    fn plan_for(&mut self, index: usize) -> FixAllList {
        let text = self.lints()[index].source_text.clone();
        let visible: Vec<VisibleLint> = self
            .lints()
            .iter()
            .filter(|item| item.source_text == text)
            .map(|item| {
                let mut lint = item.lint.clone();
                lint.message = message_with_chinese(&item.rule_name, &lint.message);
                VisibleLint {
                    rule_name: item.rule_name.clone(),
                    lint,
                }
            })
            .collect();
        (self.plan_fix_all)(&text, &visible)
    }

    /// Writes the previewed edits. The popup closes when the text changes, so they still fit.
    fn apply_fix_all(&mut self, index: usize) {
        if let Some(list) = self.fix_all.take()
            && let Some(item) = self
                .last_lints
                .as_mut()
                .and_then(|lints| lints.get_mut(index))
        {
            item.apply_fixes(list.selected_edits());
        }
        self.close_popup();
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn warn_about_write(&mut self, failure: WriteFailure) {
        self.write_warning_pending = Some(failure);
    }

    /// Handles the end of a write. Returns whether the display needs repainting.
    #[cfg(any(target_os = "macos", test))]
    pub fn write_ended(&mut self, outcome: Result<(), WriteFailure>, now: Instant) -> bool {
        match (self.replacing.take(), outcome) {
            (None, Ok(())) => return false,
            (Some((app_id, version)), Ok(())) => {
                (self.strip_clicked)(&app_id, StripAction::Replace(version));
            }
            (Some((app_id, _)), Err(WriteFailure::PictureInText | WriteFailure::NotWritten)) => {
                self.strip_state.not_replaced(app_id, now)
            }
            (_, Err(failure)) => self.warn_about_write(failure),
        }
        true
    }

    /// Starts to put `version` in the place of the sentence that the strip shows.
    fn replace_sentence(&mut self, version: String) {
        if self.replacing.is_some() {
            return;
        }
        if let Some(Strip {
            app_id,
            content: StripContent::Open { view, .. },
            ..
        }) = &self.strip
            && let Some(write) = self.sentence_writer.take()
        {
            let edit = TextEdit {
                span: view.span,
                text: version.clone(),
            };
            if write(edit) {
                self.replacing = Some((app_id.clone(), version));
            }
        }
    }

    /// Draws highlights and the active popup from the same state used by hit-testing so visible
    /// regions and clickable regions do not drift apart.
    ///
    /// Each monitor has its own window. `screen_rects` holds the bounds of every window, in the
    /// screen coordinates that lints and hit-testing use, and `window` is the index of the one being
    /// drawn. Lints are moved into that window's coordinates, and only one window draws the popup.
    ///
    /// Only the popup's owning window advances the sidebar animation and requests further frames.
    /// Once it reaches its target, an unchanged popup needs no ongoing repaint.
    pub fn render(&mut self, ui: &mut egui::Ui, screen_rects: &[egui::Rect], window: usize) {
        self.render_lints(ui, screen_rects, window);
        self.render_strip(ui, screen_rects, window);
    }

    /// Draws the strip after the popup, whose place it leaves free.
    fn render_strip(&mut self, ui: &mut egui::Ui, screen_rects: &[egui::Rect], window: usize) {
        let Some(strip) = &self.strip else {
            return;
        };
        if nearest_window(screen_rects, strip.place.line.center()) != Some(window) {
            return;
        }
        let origin = screen_rects[window].min.to_vec2();
        let cards: Vec<_> = self
            .popup_cards()
            .into_iter()
            .map(|card| card.translate(-origin))
            .collect();
        let (action, bounds) = self.strip_state.render(
            ui,
            &strip.app_id,
            &strip.place.translate(-origin),
            &strip.content,
            &cards,
            Instant::now(),
        );
        self.strip_bounds = bounds.map(|bounds| bounds.translate(origin));
        if let Some(action) = action {
            if action == StripAction::Open {
                self.strip_state.opened();
            }
            if let StripAction::Replace(version) = action {
                self.replace_sentence(version);
            } else {
                (self.strip_clicked)(&strip.app_id, action);
            }
            ui.ctx().request_repaint();
        }
    }

    fn render_lints(&mut self, ui: &mut egui::Ui, screen_rects: &[egui::Rect], window: usize) {
        // The warning lasts from the first frame that shows it.
        #[cfg(any(target_os = "macos", test))]
        if let Some(failure) = self.write_warning_pending.take() {
            let until = Instant::now() + std::time::Duration::from_secs(4);
            self.write_warning_until = Some((until, failure));
        }
        #[cfg(any(target_os = "macos", test))]
        if let Some((until, failure)) = self.write_warning_until
            && until > Instant::now()
        {
            egui::Area::new("write-warning".into()).interactable(false)
                .anchor(egui::Align2::CENTER_TOP,[0.0,48.0]).show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label(tr(match failure {
                            WriteFailure::PictureInText => "Nothing was changed. Your text has a picture or a file, and this fix could remove it. Please make the change yourself.",
                            WriteFailure::NotWritten | WriteFailure::MayHaveWritten => "Harper stopped because it could not confirm (确认) a change. Some changes may already be made. Check your text.",
                        }));
                    });
                });
            ui.ctx()
                .request_repaint_after(until.saturating_duration_since(Instant::now()));
        }
        let window_rect = screen_rects[window];
        for item in &self.retained_marks {
            draw_highlight(ui, &to_window_space(&item.rect, window_rect), &item.lint);
        }
        for positioned_lint in self.lints() {
            draw_highlight(
                ui,
                &to_window_space(&positioned_lint.rect, window_rect),
                &positioned_lint.lint,
            );
        }

        if let Some(index) = self.highlighted_lint
            && let Some(plan) = &mut self.fix_all
            && let Some(positioned_lint) = self
                .last_lints
                .as_deref()
                .and_then(|lints| lints.get(index))
        {
            if popup_window(screen_rects, &positioned_lint.rect) == Some(window) {
                let open = plan.open.len();
                let (action, rendered) = render_fix_all_card(
                    ui,
                    &to_window_space(&positioned_lint.rect, window_rect),
                    egui::Rect::from_min_size(egui::Pos2::ZERO, window_rect.size()),
                    plan,
                    self.fix_all_opened.1,
                    self.fix_all_opened.0.elapsed() < APPLY_DELAY,
                );
                if plan.open.len() != open {
                    // A pick moves the rows, so the second click of a double click must not count.
                    self.fix_all_opened.0 = Instant::now();
                }
                let rendered = rendered.translate(window_rect.min.to_vec2());
                self.rendered_popup = Some(PopupLayout {
                    list: rendered,
                    flyout: rendered,
                });
                match action {
                    Some(FixAllAction::Apply) => self.apply_fix_all(index),
                    Some(FixAllAction::Cancel) => self.close_popup(),
                    None => {}
                }
                if self.fix_all.is_none() {
                    ui.ctx().request_repaint();
                }
            }
        } else if let Some(index) = self.highlighted_lint
            && let Some(positioned_lint) = self.lints().get(index)
            && popup_window(screen_rects, &positioned_lint.rect) == Some(window)
        {
            // Only this window's fonts and DPI may determine popup measurements.
            let tip_layout = self
                .current_tip
                .map(|tip| TipLayout::new(ui.painter(), tr(tip)));
            let target = sidebar_target(&self.lints()[index].lint, self.shown_suggestion);
            let now = Instant::now();
            let dt = self
                .last_render
                .map_or(0.0, |last| (now - last).as_secs_f32());
            self.last_render = Some(now);
            self.current_sidebar_position = approach(self.current_sidebar_position, target, dt);

            let positioned_lint = &self.lints()[index];
            let rect = to_window_space(&positioned_lint.rect, window_rect);
            let layout = popup_layout_for_lint(
                &rect,
                egui::Rect::from_min_size(egui::Pos2::ZERO, window_rect.size()),
                &positioned_lint.lint,
                self.current_sidebar_position,
                tip_layout.as_ref().map_or(0.0, TipLayout::height),
            );
            let places = self
                .lints()
                .iter()
                .filter(|item| item.source_text == positioned_lint.source_text)
                .count();
            let fix_all_count = (positioned_lint.can_fix_all() && places > 1).then_some(places);
            let lint = positioned_lint.lint.clone();
            let source_text = positioned_lint.source_text.clone();
            let popup_before = (self.highlighted_lint, self.shown_suggestion);

            let (action, rendered) = render_lint_card(
                ui,
                layout,
                &lint,
                positioned_lint.rule_name == LLM_ORIGIN_TAG,
                rule_chinese(&positioned_lint.rule_name),
                self.ai_lint.as_ref(),
                &source_text,
                self.shown_suggestion,
                fix_all_count,
                tip_layout.as_ref(),
                &mut self.markdown_cache,
            );
            // Save before actions: closing must not resurrect the just-painted bounds.
            self.rendered_popup = Some(PopupLayout {
                list: rendered.list.translate(window_rect.min.to_vec2()),
                flyout: rendered.flyout.translate(window_rect.min.to_vec2()),
            });
            match action {
                Some(LintCardAction::Close) => self.close_popup(),
                Some(LintCardAction::FixAll) => {
                    self.preview_fix_all(index);
                    ui.ctx().request_repaint();
                }
                Some(LintCardAction::OpenSettings) => {
                    (self.open_settings)();
                    self.close_popup();
                }
                Some(LintCardAction::HoverSuggestion(suggestion)) => {
                    self.shown_suggestion = Some(suggestion);
                }
                Some(LintCardAction::ApplySuggestion(suggestion)) => {
                    if let Some(actionable_lint) = self
                        .last_lints
                        .as_mut()
                        .and_then(|lints| lints.get_mut(index))
                    {
                        actionable_lint.apply_suggestion(suggestion);
                    }

                    self.close_popup();
                }
                Some(LintCardAction::IgnoreLint) => {
                    if let Some((lint, source_text)) =
                        self.lints().get(index).map(|actionable_lint| {
                            (
                                actionable_lint.lint.clone(),
                                actionable_lint.source_text.clone(),
                            )
                        })
                    {
                        let document = Document::new_markdown_default_curated(&source_text);
                        (self.ignore_lint)(&lint, &document);
                    }

                    self.close_popup();
                }
                Some(LintCardAction::AddToDictionary) => {
                    if let Some((lint, source_text)) =
                        self.lints().get(index).map(|actionable_lint| {
                            (
                                actionable_lint.lint.clone(),
                                actionable_lint.source_text.clone(),
                            )
                        })
                    {
                        let document = Document::new_markdown_default_curated(&source_text);
                        let word = lint.get_str(document.get_source());
                        (self.add_to_dictionary)(&word);
                    }

                    self.close_popup();
                }
                Some(LintCardAction::DisableRule) => {
                    if let Some(rule_name) = self
                        .lints()
                        .get(index)
                        .map(|actionable_lint| actionable_lint.rule_name.clone())
                    {
                        (self.disable_rule)(&rule_name);
                    }

                    self.close_popup();
                }
                None => {}
            }

            // Actions happen after painting. Draw their result (including a cleared popup) on the
            // next frame, and keep the custom flyout animation alive only until it reaches target.
            let animating = self.highlighted_lint.is_some_and(|index| {
                self.current_sidebar_position
                    != sidebar_target(&self.lints()[index].lint, self.shown_suggestion)
            });
            if animating || popup_before != (self.highlighted_lint, self.shown_suggestion) {
                ui.ctx().request_repaint();
            }
        }
    }
}

/// Compares the ordered, display-relevant lint data without comparing OS suggestion callbacks.
/// Source text and rule identity also affect popup validity even when rectangles have not moved.
fn same_lint_display(old: &[ActionableLint], new: &[ActionableLint]) -> bool {
    old.len() == new.len()
        && old.iter().zip(new).all(|(old, new)| {
            old.rect == new.rect
                && old.lint == new.lint
                && old.rule_name == new.rule_name
                && old.source_text == new.source_text
        })
}

/// Converts accessibility rectangles into egui rectangles so rendering and hit-testing use the same
/// screen-space geometry.
pub fn rect_bounds(rect: &Rect) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(rect.x as f32, rect.y as f32),
        egui::vec2(rect.width as f32, rect.height as f32),
    )
}

/// Moves a screen-space rectangle into the coordinates of the window at `window_rect`, whose
/// top-left corner egui draws at the origin.
fn to_window_space(rect: &Rect, window_rect: egui::Rect) -> Rect {
    Rect::new(
        rect.x - window_rect.min.x as f64,
        rect.y - window_rect.min.y as f64,
        rect.width,
        rect.height,
    )
}

/// Picks the index of the window that draws the popup for the lint at `lint_rect`: the window that
/// contains the lint's center, or the nearest window when the center is outside all of them.
///
/// Exactly one window lays out and draws both cards within its viewport. When the center is on
/// the edge between two windows, the first one is picked.
fn popup_window(screen_rects: &[egui::Rect], lint_rect: &Rect) -> Option<usize> {
    nearest_window(screen_rects, rect_bounds(lint_rect).center())
}

fn nearest_window(screen_rects: &[egui::Rect], center: egui::Pos2) -> Option<usize> {
    screen_rects
        .iter()
        .map(|screen_rect| screen_rect.distance_sq_to_pos(center))
        .enumerate()
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(index, _)| index)
}

fn lint_kind_color32(lint_kind: LintKind) -> egui::Color32 {
    let color = lint_kind_color(lint_kind);

    egui::Color32::from_rgb(color.r, color.g, color.b)
}

#[cfg(test)]
mod tests {
    mod interaction;

    use super::*;
    use harper_core::{
        Span,
        linting::{Lint, Suggestion},
    };
    use std::{cell::Cell, rc::Rc, time::Duration};

    fn lint_at(x: f64) -> ActionableLint {
        ActionableLint::new(
            Rect::new(x, 100.0, 40.0, 20.0),
            "ExampleRule".to_owned(),
            Lint {
                span: Span::new(0, 3),
                message: "Example message".to_owned(),
                suggestions: vec![
                    Suggestion::Remove,
                    Suggestion::ReplaceWith("the".chars().collect()),
                ],
                ..Lint::default()
            },
            "teh word".to_owned(),
            |_| {},
        )
    }

    fn state(lints: Vec<ActionableLint>) -> RenderState {
        RenderState::new(
            lints,
            Box::new(|_, _| {}),
            Box::new(|_| {}),
            Box::new(|_| {}),
            Box::new(|| {}),
            Box::new(|_, _| FixAllList::default()),
            Box::new(|_, _| None),
            Box::new(|_, _| {}),
        )
    }

    fn paint_frame(
        state: &mut RenderState,
        context: &egui::Context,
        window: usize,
        events: Vec<egui::Event>,
    ) -> Duration {
        // Advance the custom animation deterministically without sleeping in tests.
        state.last_render = Some(Instant::now() - Duration::from_millis(16));
        let output = context.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    SCREENS[window].size(),
                )),
                events,
                ..Default::default()
            },
            |ui| state.render(ui, &SCREENS, window),
        );
        output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    #[test]
    fn popup_shows_the_ai_reason_as_written() {
        let reason = "Use *their*, see [this](https://example.com).";
        let painted = popup_text(LLM_ORIGIN_TAG, reason);

        assert!(painted.contains(&reason.to_owned()), "{painted:?}");
        assert!(painted.contains(&"AI · Grammar".to_owned()), "{painted:?}");
        assert!(!painted.contains(&"Disable this rule".to_owned()));
        assert!(!painted.contains(&"A tip".to_owned()));
    }

    #[test]
    fn popup_wraps_a_reason_with_chinese_and_keeps_all_of_it() {
        let reason = "This is a comma splice (逗号误连), so add \"but\" \
                      (连词：用来连接两个句子的词).";

        let galley = popup_galleys(LLM_ORIGIN_TAG, reason)
            .into_iter()
            .find(|galley| galley.text() == reason)
            .expect("the reason is painted");

        assert!(galley.rows.len() > 1);
        assert!(!galley.elided);
        let shown: String = galley
            .rows
            .iter()
            .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
            .collect();
        assert_eq!(shown, reason);
        assert!(galley.rows.iter().all(|row| row.rect().width() <= 170.5));
    }

    #[test]
    fn popup_keeps_harper_rules_disableable() {
        let painted = popup_text("ExampleRule", "Use *their*.");

        assert!(
            painted.contains(&"Disable this rule".to_owned()),
            "{painted:?}"
        );
        assert!(painted.contains(&"Grammar".to_owned()), "{painted:?}");
        assert!(painted.contains(&"A tip".to_owned()), "{painted:?}");
        assert!(!painted.contains(&"Use *their*.".to_owned()));
    }

    #[test]
    fn popup_uses_the_chosen_language_but_keeps_the_reason() {
        crate::ui_text::set_language(crate::ui_language::UiLanguage::Chinese);
        let painted = popup_text("ExampleRule", "Example reason");
        for text in [
            "语法",
            "忽略",
            "停用这条规则",
            "删除",
            "打开 Harper 设置",
            "Example reason",
        ] {
            assert!(painted.contains(&text.to_owned()), "{text}: {painted:?}");
        }
    }

    #[test]
    fn every_tip_is_translated() {
        let chinese = crate::ui_language::UiLanguage::Chinese;
        for tip in tips::TIPS {
            assert_ne!(crate::ui_text::tr_in(chinese, tip), *tip);
        }
    }

    /// The text that the popup of one lint paints.
    fn popup_text(rule_name: &str, message: &str) -> Vec<String> {
        popup_galleys(rule_name, message)
            .iter()
            .map(|galley| galley.text().to_owned())
            .collect()
    }

    fn popup_galleys(rule_name: &str, message: &str) -> Vec<std::sync::Arc<egui::Galley>> {
        let mut lint = lint_at(100.0);
        lint.rule_name = rule_name.to_owned();
        lint.lint.lint_kind = LintKind::Grammar;
        lint.lint.message = message.to_owned();
        let mut state = state(vec![lint]);
        state.open_popup(Some(0), || Some("A tip"));
        let context = super::super::fonts::context();
        let mut texts = Vec::new();
        // The first frame of a new card is a hidden sizing pass.
        for _ in 0..3 {
            let output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        SCREENS[0].size(),
                    )),
                    ..Default::default()
                },
                |ui| state.render(ui, &SCREENS, 0),
            );
            texts.clear();
            for clipped in &output.shapes {
                collect_texts(&clipped.shape, &mut texts);
            }
        }
        texts.into_iter().map(|text| text.galley).collect()
    }

    fn collect_texts(shape: &egui::Shape, texts: &mut Vec<egui::epaint::TextShape>) {
        match shape {
            egui::Shape::Text(text) => texts.push(text.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect_texts(shape, texts)),
            _ => {}
        }
    }

    #[test]
    fn fix_all_writes_only_the_previewed_edits_after_apply() {
        let written = Rc::new(Cell::new(0));
        let count = written.clone();
        let fixable = move |x| {
            let count = count.clone();
            lint_at(x).with_fix_all(move |edits| count.set(edits.len()))
        };
        let mut state = state(vec![fixable(100.0), fixable(200.0)]);
        state.plan_fix_all = Box::new(|text, visible| {
            crate::fix_all::plan(
                text,
                visible,
                vec![],
                &harper_llm::fix_all::LlmState::Unavailable,
                false,
            )
        });
        for item in state.last_lints.as_mut().unwrap() {
            item.lint.suggestions.truncate(1);
        }

        state.open_popup(Some(0), || None);
        state.preview_fix_all(0);
        assert!(state.fix_all.is_some());
        assert_eq!(written.get(), 0);

        state.apply_fix_all(0);
        assert_eq!(written.get(), 1);
        assert_eq!(state.highlighted_lint, None);
        assert!(state.fix_all.is_none());
    }

    #[test]
    fn a_text_change_discards_the_fix_all_preview() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        state.preview_fix_all(0);
        let mut changed = lint_at(100.0);
        changed.source_text = format!("{}!", changed.source_text).into();

        state.set_lints(vec![changed]);

        assert!(state.fix_all.is_none());
    }

    #[test]
    fn a_write_warning_waits_for_a_frame_that_shows_it() {
        let context = egui::Context::default();
        let mut state = state(Vec::new());

        state.warn_about_write(WriteFailure::MayHaveWritten);
        assert!(state.write_warning_until.is_none());
        paint_frame(&mut state, &context, 0, Vec::new());

        assert!(state.write_warning_pending.is_none());
        assert!(
            state
                .write_warning_until
                .is_some_and(|(until, _)| until > Instant::now())
        );
    }

    #[test]
    fn unchanged_empty_lints_do_not_repaint() {
        let mut state = state(Vec::new());
        assert!(!state.set_lints(Vec::new()));
    }

    #[test]
    fn identical_lints_do_not_repaint_or_close_popup() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || Some("Keep this tip"));
        assert!(!state.set_lints(vec![lint_at(100.0)]));
        assert_eq!(state.highlighted_lint, Some(0));
        assert_eq!(state.current_tip, Some("Keep this tip"));
    }

    #[test]
    fn changed_lint_data_repaints() {
        let changes: [fn(&mut ActionableLint); 11] = [
            |lint| lint.rect.x += 1.0,
            |lint| lint.rect.y += 1.0,
            |lint| lint.rect.width += 1.0,
            |lint| lint.rect.height += 1.0,
            |lint| lint.rule_name.push('!'),
            |lint| lint.source_text = format!("{}!", lint.source_text).into(),
            |lint| lint.lint.message.push('!'),
            |lint| lint.lint.span = Span::new(4, 8),
            |lint| lint.lint.lint_kind = LintKind::Spelling,
            |lint| lint.lint.suggestions.clear(),
            |lint| lint.lint.priority = 1,
        ];
        for change in changes {
            let mut state = state(vec![lint_at(100.0)]);
            let mut changed = lint_at(100.0);
            change(&mut changed);
            assert!(state.set_lints(vec![changed]));
        }
    }

    #[test]
    fn adding_removing_and_reordering_lints_repaints() {
        let mut state = state(Vec::new());
        assert!(state.set_lints(vec![lint_at(100.0)]));
        assert!(state.set_lints(vec![lint_at(100.0), lint_at(200.0)]));
        assert!(state.set_lints(vec![lint_at(200.0), lint_at(100.0)]));
        assert!(state.set_lints(vec![lint_at(100.0)]));
        assert!(state.set_lints(Vec::new()));
        assert!(!state.set_lints(Vec::new()));
    }

    #[test]
    fn unchanged_display_still_replaces_suggestion_callback() {
        let applied = Rc::new(Cell::new(false));
        let mut state = state(vec![lint_at(100.0)]);
        let lint = lint_at(100.0);
        let callback_applied = applied.clone();
        let updated = ActionableLint::new(
            lint.rect,
            lint.rule_name,
            lint.lint,
            lint.source_text,
            move |_| callback_applied.set(true),
        );
        assert!(!state.set_lints(vec![updated]));
        state.last_lints.as_mut().unwrap()[0].apply_suggestion(Suggestion::Remove);
        assert!(applied.get());
    }

    #[test]
    fn moving_lint_preserves_popup_but_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        assert!(state.set_lints(vec![lint_at(200.0)]));
        assert_eq!(state.highlighted_lint, Some(0));
    }

    #[test]
    fn changed_source_closes_popup_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        let mut changed = lint_at(100.0);
        changed.source_text = format!("{}!", changed.source_text).into();
        assert!(state.set_lints(vec![changed]));
        assert_eq!(state.highlighted_lint, None);
    }

    #[test]
    fn removed_lint_closes_popup_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        assert!(state.set_lints(Vec::new()));
        assert_eq!(state.highlighted_lint, None);
    }

    #[test]
    fn removed_suggestion_clears_selected_row_and_repaints() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        state.shown_suggestion = Some(1);
        let mut changed = lint_at(100.0);
        changed.lint.suggestions.pop();
        assert!(state.set_lints(vec![changed]));
        assert_eq!(state.highlighted_lint, Some(0));
        assert_eq!(state.shown_suggestion, None);
    }

    #[test]
    fn static_overlay_stops_requesting_frames() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        for _ in 0..5 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn sidebar_animation_requests_frames_then_stops() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        state.shown_suggestion = Some(1);
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::ZERO
        );
        for _ in 0..100 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            state.current_sidebar_position,
            sidebar_target(&state.lints()[0].lint, Some(1))
        );
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn popup_animation_does_not_repaint_other_monitors() {
        let context = egui::Context::default();
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        state.shown_suggestion = Some(1);
        for _ in 0..5 {
            paint_frame(&mut state, &context, 1, Vec::new());
        }
        assert_eq!(state.current_sidebar_position, FIRST_ROW_OFFSET);
        assert_eq!(
            paint_frame(&mut state, &context, 1, Vec::new()),
            Duration::MAX
        );
    }

    #[test]
    fn transient_chromium_bounds_failure_preserves_only_paint() {
        let mut state = state(vec![lint_at(100.0)]);
        state.open_popup(Some(0), || None);
        let now = Instant::now();
        assert!(state.read_failed(now));
        assert!(state.lints().is_empty());
        assert_eq!(state.retained_marks.len(), 1);
        assert_eq!(state.highlighted_lint, None);
        assert_eq!(
            state.hit_target_at_pos(egui::pos2(110., 110.)),
            HitTarget::None
        );
        assert!(state.read_failed(now + Duration::from_millis(150)));
        assert!(state.retained_marks.is_empty());
        assert!(state.set_lints(vec![lint_at(100.0)]));
    }

    #[test]
    fn release_after_debounce_clears_actions_cannot_edit() {
        let context = egui::Context::default();
        let lint = lint_at(100.0);
        let mut state = state(vec![ActionableLint::new(
            lint.rect,
            lint.rule_name,
            lint.lint,
            lint.source_text,
            |_| panic!("stale click applied"),
        )]);
        state.open_popup(Some(0), || None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        let pos = state.popup_layout().unwrap().list.min + egui::vec2(80.0, 20.0);
        let events = |pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        paint_frame(&mut state, &context, 0, events(true));
        state.set_lints(Vec::new());
        paint_frame(&mut state, &context, 0, events(false));
        assert!(state.popup_layout().is_none());
        assert_eq!(state.hit_target_at_pos(pos), HitTarget::None);
    }

    #[test]
    fn applying_suggestion_requests_frame_to_clear_popup() {
        let context = egui::Context::default();
        let applied = Rc::new(Cell::new(None));
        let callback = applied.clone();
        let lint = lint_at(100.0);
        let mut state = state(vec![ActionableLint::new(
            lint.rect,
            lint.rule_name,
            lint.lint,
            lint.source_text,
            move |_| assert!(callback.replace(Some(Instant::now())).is_none()),
        )]);
        state.open_popup(Some(0), || None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        let pos = state.popup_layout().unwrap().list.min + egui::vec2(80.0, 20.0);
        for pressed in [true, false] {
            let start = Instant::now();
            let delay = paint_frame(
                &mut state,
                &context,
                0,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert_eq!(delay, Duration::ZERO);
            if pressed {
                assert!(applied.get().is_none());
            } else {
                let at = applied.get().expect("must apply in the release frame");
                eprintln!("egui release to suggestion callback: {:?}", at - start);
            }
        }
        assert_eq!(state.highlighted_lint, None);
        for _ in 0..30 {
            paint_frame(&mut state, &context, 0, Vec::new());
        }
        assert_eq!(
            paint_frame(&mut state, &context, 0, Vec::new()),
            Duration::MAX
        );
    }

    /// A built-in display at the origin, with an external display to its left and above it.
    const BUILT_IN: egui::Rect =
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1512.0, 982.0));
    const EXTERNAL: egui::Rect =
        egui::Rect::from_min_max(egui::pos2(-3008.0, -392.0), egui::pos2(0.0, 1300.0));
    const SCREENS: [egui::Rect; 2] = [BUILT_IN, EXTERNAL];

    #[test]
    fn to_window_space_moves_rect_by_window_origin() {
        let rect = Rect::new(-2900.0, -300.0, 30.0, 12.0);

        assert_eq!(
            to_window_space(&rect, EXTERNAL),
            Rect::new(108.0, 92.0, 30.0, 12.0)
        );
        assert_eq!(to_window_space(&rect, BUILT_IN), rect);
    }

    #[test]
    fn popup_with_tip_uses_window_coordinates_and_preserves_hit_test_size() {
        let rect = Rect::new(-2900.0, -300.0, 30.0, 12.0);
        let lint = harper_core::linting::Lint::default();

        for tip_height in [0.0, 80.0] {
            let screen_layout =
                popup_layout_for_lint(&rect, EXTERNAL, &lint, FIRST_ROW_OFFSET, tip_height);
            let window_layout = popup_layout_for_lint(
                &to_window_space(&rect, EXTERNAL),
                egui::Rect::from_min_size(egui::Pos2::ZERO, EXTERNAL.size()),
                &lint,
                FIRST_ROW_OFFSET,
                tip_height,
            );

            assert_eq!(
                window_layout.list,
                screen_layout.list.translate(-EXTERNAL.min.to_vec2())
            );
            assert_eq!(
                window_layout.flyout,
                screen_layout.flyout.translate(-EXTERNAL.min.to_vec2())
            );
        }
    }

    #[test]
    fn popup_window_contains_lint() {
        let on_built_in = Rect::new(100.0, 100.0, 30.0, 12.0);
        let on_external = Rect::new(-2900.0, -300.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &on_built_in), Some(0));
        assert_eq!(popup_window(&SCREENS, &on_external), Some(1));
    }

    #[test]
    fn popup_window_is_nearest_when_lint_center_is_off_screen() {
        let below_built_in = Rect::new(100.0, 975.0, 30.0, 20.0);
        let left_of_external = Rect::new(-3030.0, 100.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &below_built_in), Some(0));
        assert_eq!(popup_window(&SCREENS, &left_of_external), Some(1));
        assert_eq!(popup_window(&[BUILT_IN], &left_of_external), Some(0));
    }

    #[test]
    fn popup_window_picks_one_window_for_lint_on_shared_edge() {
        let on_edge = Rect::new(-15.0, 100.0, 30.0, 12.0);

        assert_eq!(popup_window(&SCREENS, &on_edge), Some(0));
        assert_eq!(popup_window(&[EXTERNAL, BUILT_IN], &on_edge), Some(0));
    }
}
