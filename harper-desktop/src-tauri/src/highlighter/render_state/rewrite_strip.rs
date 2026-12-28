//! The strip with the formal and the casual version of the sentence at the cursor.

use std::time::{Duration, Instant};

use super::fix_all_card::progress_ring;
use super::render_lint_card::{dialog_button, hover_text};
use super::strip_place::{MARGIN, StripPlace};
use crate::{
    rewrite_worker::{RewriteState, RewriteView},
    ui_text::tr,
};

const MAX_WIDTH: f32 = 420.0;
const PADDING: f32 = 11.0;
const LINE_HEIGHT: f32 = 30.0;
/// How long the strip says that the sentence is already natural.
const NATURAL_TIME: Duration = Duration::from_secs(3);

const BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xea, 0xf4, 0xf5);
const HOVER_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xd5, 0xe8, 0xea);
const BORDER: egui::Color32 = egui::Color32::from_rgb(0x8f, 0xb9, 0xbd);
const SHADOW: egui::Color32 = egui::Color32::from_rgba_unmultiplied_const(31, 75, 82, 56);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(0x15, 0x5a, 0x62);
const BUTTON: egui::Color32 = egui::Color32::from_rgb(0x1f, 0x6f, 0x78);
const FAILED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x7a, 0x33, 0x00);

#[derive(Debug, Clone, PartialEq)]
pub enum StripContent {
    /// Only the small button that opens the strip.
    Folded,
    Open(RewriteView),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripAction {
    Open,
    Fold,
    Retry,
}

/// What the strip remembers between two frames.
#[derive(Default)]
pub struct StripState {
    /// The natural sentence that is shown, and since when.
    natural: Option<(String, Instant)>,
    /// What was drawn last, with its width and height.
    measured: Option<(StripContent, f32, f32)>,
}

impl StripState {
    /// Draws the strip at `place` in the window coordinates of `ui`. Returns the click and the
    /// bounds, which are `None` while nothing can be seen.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        place: &StripPlace,
        content: &StripContent,
        now: Instant,
    ) -> (Option<StripAction>, Option<egui::Rect>) {
        let content = self.after_natural(ui, content, now);
        let folded = content == StripContent::Folded;
        let viewport = ui.ctx().content_rect();
        let width = (place.window.intersect(viewport).width() - 2.0 * MARGIN).min(MAX_WIDTH);
        let max_height = viewport.height() / 3.0;

        // The height decides whether the strip fits next to the cursor, so new content is measured
        // before it is shown.
        let known = self
            .measured
            .as_ref()
            .filter(|(old, old_width, _)| *old == content && *old_width == width)
            .map(|(.., height)| *height);
        let pill = folded.then(|| pill_galley(ui));
        let size = pill
            .as_ref()
            .map_or(egui::vec2(width, known.unwrap_or(max_height)), |galley| {
                egui::vec2(galley.size().x + 24.0, LINE_HEIGHT)
            });
        let bounds = place.find(viewport, size);
        if width <= 0.0 || bounds.is_none() && (folded || known.is_some()) {
            return (None, None);
        }
        let visible = folded || known.is_some();
        let bounds = bounds.unwrap_or(egui::Rect::from_min_size(viewport.min, size));

        let drawn = egui::Area::new(egui::Id::new("harper-rewrite-strip"))
            .order(egui::Order::Foreground)
            .fixed_pos(bounds.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                if !visible {
                    ui.set_invisible();
                }
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                match (&content, pill) {
                    (StripContent::Open(view), _) => render_open(ui, view, width),
                    (_, Some(galley)) => render_pill(ui, size, galley),
                    (_, None) => None,
                }
            });
        let rect = drawn.response.rect;
        if !folded && known.is_none_or(|height| (height - rect.height()).abs() > 0.5) {
            self.measured = Some((content, width, rect.height()));
            ui.ctx().request_repaint();
        }
        (drawn.inner, visible.then_some(rect))
    }

    /// Folds the strip some time after it said that the sentence is natural. A click on the button
    /// shows that again.
    fn after_natural(
        &mut self,
        ui: &egui::Ui,
        content: &StripContent,
        now: Instant,
    ) -> StripContent {
        let StripContent::Open(view) = content else {
            self.natural = None;
            return content.clone();
        };
        if view.state != RewriteState::Natural {
            self.natural = None;
            return content.clone();
        }
        if self
            .natural
            .as_ref()
            .is_none_or(|(sentence, _)| *sentence != view.sentence)
        {
            self.natural = Some((view.sentence.clone(), now));
        }
        let since = self.natural.as_ref().map_or(now, |(_, since)| *since);
        let left = NATURAL_TIME.saturating_sub(now.saturating_duration_since(since));
        if left.is_zero() {
            return StripContent::Folded;
        }
        ui.ctx().request_repaint_after(left);
        content.clone()
    }

    /// Starts anew after a click on the small button.
    pub fn opened(&mut self) {
        self.natural = None;
    }
}

fn render_open(ui: &mut egui::Ui, view: &RewriteView, width: f32) -> Option<StripAction> {
    let mut action = None;
    frame().show(ui, |ui| {
        // The border takes one point on each side.
        let inner_width = width - 2.0 * PADDING - 2.0;
        ui.set_width(inner_width);
        let status = match &view.state {
            // Drawn once the strip can show the versions.
            RewriteState::Ready { .. } => return,
            RewriteState::Waiting => ("Thinking of a formal and a casual version…", ACCENT),
            RewriteState::Failed => (
                "Could not get the two versions. Corrections still work.",
                FAILED_COLOR,
            ),
            RewriteState::Natural => (
                "This sentence is already natural. No need to change it.",
                ACCENT,
            ),
        };
        action = line(ui, |ui| {
            let mut clicked = None;
            if view.state == RewriteState::Failed {
                ui.add_space(6.0);
                if outlined_button(ui, tr("Try again"), tr("Ask the AI service once more")) {
                    clicked = Some(StripAction::Retry);
                }
                ui.add_space(6.0);
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                if view.state == RewriteState::Waiting {
                    progress_ring(ui);
                    ui.add_space(8.0);
                }
                let text = egui::RichText::new(tr(status.0)).size(12.5).color(status.1);
                ui.add(egui::Label::new(text).wrap().selectable(false));
            });
            clicked
        });
    });
    action
}

fn frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BACKGROUND)
        .stroke(egui::Stroke::new(1.0_f32, BORDER))
        .corner_radius(8.0)
        .inner_margin(egui::Margin {
            left: PADDING as i8,
            right: PADDING as i8,
            top: 3,
            bottom: 5,
        })
        .shadow(egui::Shadow {
            offset: [0, 4],
            blur: 12,
            spread: 0,
            color: SHADOW,
        })
}

fn pill_galley(ui: &egui::Ui) -> std::sync::Arc<egui::Galley> {
    let text = format!("{} · {}", tr("Formal"), tr("Casual"));
    let font = egui::FontId::proportional(12.0);
    ui.painter().layout_no_wrap(text, font, ACCENT)
}

fn render_pill(
    ui: &mut egui::Ui,
    size: egui::Vec2,
    galley: std::sync::Arc<egui::Galley>,
) -> Option<StripAction> {
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    let shape = frame()
        .fill(if response.hovered() {
            HOVER_BACKGROUND
        } else {
            BACKGROUND
        })
        .corner_radius(LINE_HEIGHT / 2.0)
        .inner_margin(0.0)
        .paint(rect.shrink(1.0));
    ui.painter().add(shape);
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, ACCENT);
    let response = hover_text(
        response.on_hover_cursor(egui::CursorIcon::PointingHand),
        tr("Show other ways to say the sentence at the cursor"),
    );
    response.clicked().then_some(StripAction::Open)
}

/// One line with the fold button on its right. `contents` fills the rest from the right.
fn line(
    ui: &mut egui::Ui,
    contents: impl FnOnce(&mut egui::Ui) -> Option<StripAction>,
) -> Option<StripAction> {
    let size = egui::vec2(ui.available_width(), LINE_HEIGHT);
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| {
        ui.set_min_height(LINE_HEIGHT);
        let text = egui::RichText::new(tr("Fold")).size(12.0).color(ACCENT);
        let fold = ui
            .add(
                egui::Label::new(text)
                    .selectable(false)
                    .sense(egui::Sense::click()),
            )
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let fold = hover_text(
            fold,
            tr("Fold it in this app. Nothing is sent while it is folded."),
        );
        ui.add_space(8.0);
        let action = contents(ui);
        if fold.clicked() {
            return Some(StripAction::Fold);
        }
        action
    })
    .inner
}

fn outlined_button(ui: &mut egui::Ui, text: &str, hover: &str) -> bool {
    let button = dialog_button(ui, text, hover, (egui::Color32::WHITE, ACCENT));
    ui.painter().rect_stroke(
        button.rect,
        6.0,
        egui::Stroke::new(1.0_f32, BUTTON),
        egui::StrokeKind::Inside,
    );
    button.clicked()
}

#[cfg(test)]
#[path = "rewrite_strip_tests.rs"]
mod tests;
