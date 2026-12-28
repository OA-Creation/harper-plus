//! The strip with the formal and the casual version of the sentence at the cursor.

use std::time::{Duration, Instant};

use harper_llm::Rewrite;

use super::super::fonts;
use super::fix_all_card::progress_ring;
use super::render_lint_card::{
    MUTED_TEXT_COLOR, TEXT_COLOR, dialog_button, dialog_button_width, hover_text,
};
use super::strip_place::{MARGIN, StripPlace};
use crate::{
    rewrite_worker::{RewriteState, RewriteView},
    ui_text::{tr, tr_with},
};

const MAX_WIDTH: f32 = 420.0;
/// Below this width, the strip shows one version at a time.
const BOTH_VERSIONS_WIDTH: f32 = 340.0;
const TEXT_LINE_HEIGHT: f32 = 18.0;
const PADDING: f32 = 11.0;
const LINE_HEIGHT: f32 = 30.0;
/// An open strip needs this much to show any of its states. Longer versions scroll.
const MIN_HEIGHT: f32 = 130.0;
/// How long the strip says that the sentence is already natural.
const NATURAL_TIME: Duration = Duration::from_secs(3);
/// How long the strip says that a sentence was not replaced.
const NOT_REPLACED_TIME: Duration = Duration::from_secs(4);
/// New versions cannot be used for this long, because a double click on the small button or a click
/// meant for the versions before could hit them.
const USE_DELAY: Duration = Duration::from_millis(500);

const BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xea, 0xf4, 0xf5);
const HOVER_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xd5, 0xe8, 0xea);
const BORDER: egui::Color32 = egui::Color32::from_rgb(0x8f, 0xb9, 0xbd);
const DIVIDER: egui::Color32 = egui::Color32::from_rgb(0xcf, 0xe1, 0xe3);
const SHADOW: egui::Color32 = egui::Color32::from_rgba_unmultiplied_const(31, 75, 82, 56);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(0x15, 0x5a, 0x62);
const BUTTON: egui::Color32 = egui::Color32::from_rgb(0x1f, 0x6f, 0x78);
const FAILED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x7a, 0x33, 0x00);

#[derive(Debug, Clone, PartialEq)]
pub enum StripContent {
    /// Only the small button that opens the strip.
    Folded,
    Open {
        view: RewriteView,
        /// Whether the text has other sentences, so that the strip must name its own.
        among_others: bool,
    },
    /// The last click on "Use this" changed nothing.
    NotReplaced,
}

/// The strip for the editor that was just read.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    pub app_id: String,
    pub place: StripPlace,
    pub content: StripContent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StripAction {
    Open,
    Fold,
    Retry,
    /// Puts this version in the place of the sentence.
    Replace(String),
}

/// What the strip remembers between two frames.
#[derive(Default)]
pub struct StripState {
    shows_casual: bool,
    /// The natural sentence that is shown, and since when.
    natural: Option<(String, Instant)>,
    /// The app in which a sentence was not replaced, and when.
    not_replaced: Option<(String, Instant)>,
    /// The versions that are shown, and since when.
    versions: Option<(RewriteState, Instant)>,
    /// What was drawn last, with the greatest size it could have and its height.
    measured: Option<(StripContent, egui::Vec2, f32)>,
}

fn width_at(place: &StripPlace, viewport: egui::Rect) -> f32 {
    (place.window.intersect(viewport).width() - 2.0 * MARGIN).min(MAX_WIDTH)
}

/// Whether an open strip can be seen at `place` beside the open `cards`.
pub fn has_room(place: &StripPlace, viewport: egui::Rect, cards: &[egui::Rect]) -> bool {
    let size = egui::vec2(width_at(place, viewport), MIN_HEIGHT);
    size.x > 0.0
        && place
            .find(viewport, size)
            .is_some_and(|bounds| !cards.iter().any(|card| card.intersects(bounds)))
}

impl StripState {
    /// Draws the strip at `place` in the window coordinates of `ui`, unless it would cover one of
    /// the open `cards`. Returns the click and the bounds, which are `None` while nothing can be
    /// seen.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        app_id: &str,
        place: &StripPlace,
        content: &StripContent,
        cards: &[egui::Rect],
        now: Instant,
    ) -> (Option<StripAction>, Option<egui::Rect>) {
        let content = self.after_natural(ui, content, now);
        let content = self.after_not_replaced(ui, app_id, content, now);
        let folded = content == StripContent::Folded;
        let viewport = ui.ctx().content_rect();
        let width = width_at(place, viewport);
        let max_height = (viewport.height() / 3.0).min(place.room(viewport));
        let max_size = egui::vec2(width, max_height);

        // The height decides whether the strip fits next to the cursor, so new content is measured
        // before it is shown.
        let known = self
            .measured
            .as_ref()
            .filter(|(old, old_size, _)| *old == content && *old_size == max_size)
            .map(|(.., height)| *height);
        let pill = folded.then(|| pill_galley(ui));
        let size = pill
            .as_ref()
            .map_or(egui::vec2(width, known.unwrap_or(max_height)), |galley| {
                egui::vec2(galley.size().x + 24.0, LINE_HEIGHT)
            });
        let bounds = place
            .find(viewport, size)
            .filter(|bounds| !cards.iter().any(|card| card.intersects(*bounds)));
        if width <= 0.0 || bounds.is_none() && (folded || known.is_some()) {
            return (None, None);
        }
        let visible = folded || known.is_some();
        let versions = match &content {
            StripContent::Open { view, .. } if visible => Some(&view.state),
            _ => None,
        };
        if self.versions.as_ref().map(|(state, _)| state) != versions {
            self.versions = versions.map(|state| (state.clone(), now));
        }
        let bounds = bounds.unwrap_or(egui::Rect::from_min_size(viewport.min, size));

        let drawn = egui::Area::new(egui::Id::new("harper-rewrite-strip"))
            .order(egui::Order::Foreground)
            .fixed_pos(bounds.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                if !visible {
                    ui.set_invisible();
                }
                // Otherwise the size of the last frame would limit the new content.
                ui.set_max_size(max_size);
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                match (&content, pill) {
                    (StripContent::Open { view, among_others }, _) => {
                        self.render_open(ui, view, *among_others, width, max_height)
                    }
                    (StripContent::NotReplaced, _) => frame()
                        .show(ui, |ui| {
                            ui.set_width(width - 2.0 * PADDING - 2.0);
                            line(ui, |ui| {
                                status_text(
                                    ui,
                                    "Not replaced. Your text is unchanged. Did the text, the app or the input source change?",
                                    FAILED_COLOR,
                                );
                                None
                            })
                        })
                        .inner,
                    (_, Some(galley)) => render_pill(ui, size, galley),
                    (_, None) => None,
                }
            });
        let rect = drawn.response.rect;
        if !folded && known.is_none_or(|height| (height - rect.height()).abs() > 0.5) {
            self.measured = Some((content, max_size, rect.height()));
            ui.ctx().request_repaint();
        }
        let too_soon = self
            .versions
            .as_ref()
            .is_none_or(|(_, since)| now.saturating_duration_since(*since) < USE_DELAY);
        let action = drawn
            .inner
            .filter(|action| !(too_soon && matches!(action, StripAction::Replace(_))));
        (action, visible.then_some(rect))
    }

    /// Says for a moment that the sentence was not replaced, while the strip is open in that app.
    fn after_not_replaced(
        &self,
        ui: &egui::Ui,
        app_id: &str,
        content: StripContent,
        now: Instant,
    ) -> StripContent {
        if let Some((app, since)) = &self.not_replaced
            && app == app_id
            && content != StripContent::Folded
        {
            let left = NOT_REPLACED_TIME.saturating_sub(now.saturating_duration_since(*since));
            if !left.is_zero() {
                ui.ctx().request_repaint_after(left);
                return StripContent::NotReplaced;
            }
        }
        content
    }

    #[cfg(any(target_os = "macos", test))]
    pub fn not_replaced(&mut self, app_id: String, now: Instant) {
        self.not_replaced = Some((app_id, now));
    }

    /// Folds the strip some time after it said that the sentence is natural. A click on the button
    /// shows that again.
    fn after_natural(
        &mut self,
        ui: &egui::Ui,
        content: &StripContent,
        now: Instant,
    ) -> StripContent {
        let StripContent::Open { view, .. } = content else {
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

    fn render_open(
        &mut self,
        ui: &mut egui::Ui,
        view: &RewriteView,
        among_others: bool,
        width: f32,
        max_height: f32,
    ) -> Option<StripAction> {
        let mut action = None;
        frame().show(ui, |ui| {
            // The border takes one point on each side.
            let inner_width = width - 2.0 * PADDING - 2.0;
            ui.set_width(inner_width);
            let status = match &view.state {
                RewriteState::Ready { formal, casual } => {
                    let versions: Vec<(&str, &Rewrite)> = [("Formal", formal), ("Casual", casual)]
                        .into_iter()
                        .filter_map(|(name, version)| Some((name, version.as_ref()?)))
                        .collect();
                    let one_at_a_time = width < BOTH_VERSIONS_WIDTH && versions.len() > 1;
                    if one_at_a_time {
                        action = self.version_buttons(ui);
                    } else {
                        let title = match versions.len() {
                            _ if among_others => tr_with(
                                "At the cursor: {sentence}",
                                &[("sentence", &view.sentence)],
                            ),
                            1 => tr("Another way to say this sentence").to_owned(),
                            _ => tr("Two other ways to say this sentence").to_owned(),
                        };
                        action = line(ui, |ui| {
                            cut_off_label(ui, &title);
                            None
                        });
                    }
                    let used = ui.min_rect().height();
                    let scrolled = egui::ScrollArea::vertical()
                        .id_salt((&view.sentence, self.shows_casual))
                        .max_height((max_height - used - 12.0).max(LINE_HEIGHT))
                        .show(ui, |ui| {
                            if one_at_a_time {
                                let (_, version) = versions[usize::from(self.shows_casual)];
                                let text = egui::RichText::new(&version.text)
                                    .size(13.0)
                                    .line_height(Some(TEXT_LINE_HEIGHT))
                                    .color(TEXT_COLOR);
                                ui.add(egui::Label::new(text).wrap().selectable(false));
                                ui.add_space(8.0);
                                let clicked = use_button(ui, &view.sentence, version);
                                ui.add_space(4.0);
                                clicked
                            } else {
                                version_rows(ui, &view.sentence, &versions)
                            }
                        });
                    action = action.take().or(scrolled.inner);
                    return;
                }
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
                    if outlined_button(
                        ui,
                        tr("Try again"),
                        tr("Ask the AI service once more"),
                        false,
                    ) {
                        clicked = Some(StripAction::Retry);
                    }
                    ui.add_space(6.0);
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if view.state == RewriteState::Waiting {
                        progress_ring(ui);
                        ui.add_space(8.0);
                    }
                    status_text(ui, status.0, status.1);
                });
                clicked
            });
        });
        action
    }

    fn version_buttons(&mut self, ui: &mut egui::Ui) -> Option<StripAction> {
        ui.add_space(3.0);
        let action = line(ui, |ui| {
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (name, casual) in [("Formal", false), ("Casual", true)] {
                    if outlined_button(
                        ui,
                        tr(name),
                        tr("Show this version"),
                        self.shows_casual == casual,
                    ) {
                        self.shows_casual = casual;
                        ui.ctx().request_repaint();
                    }
                }
            });
            None
        });
        ui.add_space(5.0);
        action
    }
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

fn status_text(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let text = egui::RichText::new(tr(text)).size(12.5).color(color);
        ui.add(egui::Label::new(text).wrap().selectable(false));
    });
}

fn cut_off_label(ui: &mut egui::Ui, text: &str) {
    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let text = egui::RichText::new(text).size(11.5).color(MUTED_TEXT_COLOR);
        ui.add(egui::Label::new(text).truncate().selectable(false));
    });
}

fn outlined_button(ui: &mut egui::Ui, text: &str, hover: &str, pressed: bool) -> bool {
    let colors = if pressed {
        (BUTTON, egui::Color32::WHITE)
    } else {
        (egui::Color32::WHITE, ACCENT)
    };
    let button = dialog_button(ui, text, hover, colors);
    ui.painter().rect_stroke(
        button.rect,
        6.0,
        egui::Stroke::new(1.0_f32, BUTTON),
        egui::StrokeKind::Inside,
    );
    button.clicked()
}

/// The button that puts `version` in the place of `sentence`. A press that began on another
/// sentence or version is not a click on it.
fn use_button(ui: &mut egui::Ui, sentence: &str, version: &Rewrite) -> Option<StripAction> {
    let clicked = ui.push_id((sentence, &version.text), |ui| {
        outlined_button(
            ui,
            tr("Use this"),
            tr("Replace the sentence at the cursor with this version"),
            false,
        )
    });
    clicked
        .inner
        .then(|| StripAction::Replace(version.text.clone()))
}

fn version_rows(
    ui: &mut egui::Ui,
    sentence: &str,
    versions: &[(&str, &Rewrite)],
) -> Option<StripAction> {
    let mut action = None;
    let names: Vec<_> = versions
        .iter()
        .map(|(name, _)| {
            ui.painter()
                .layout_no_wrap(tr(name).to_owned(), fonts::bold(12.5), ACCENT)
        })
        .collect();
    let name_width = names.iter().map(|name| name.size().x).fold(0.0, f32::max) + 10.0;
    let button_width = dialog_button_width(ui, tr("Use this"));
    for (index, ((_, version), name)) in versions.iter().zip(names).enumerate() {
        let width = ui.available_width();
        let layout = |text: &str, size, color, line_height| {
            let format = egui::TextFormat {
                line_height,
                ..egui::TextFormat::simple(egui::FontId::proportional(size), color)
            };
            let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format);
            job.wrap.max_width = width - name_width - button_width - 8.0;
            ui.painter().layout_job(job)
        };
        let text = layout(&version.text, 13.0, TEXT_COLOR, Some(TEXT_LINE_HEIGHT));
        let note =
            (!version.note.is_empty()).then(|| layout(&version.note, 11.5, MUTED_TEXT_COLOR, None));
        let note_height = note.as_ref().map_or(0.0, |note| note.size().y + 2.0);
        let height = (text.size().y + note_height + 14.0).max(LINE_HEIGHT + 8.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let painter = ui.painter();
        if index > 0 {
            let stroke = egui::Stroke::new(1.0_f32, DIVIDER);
            painter.hline(rect.x_range(), rect.top() + 0.5, stroke);
        }
        let name_top = rect.center().y - name.size().y / 2.0;
        painter.galley(egui::pos2(rect.left(), name_top), name, ACCENT);
        let left = rect.left() + name_width;
        let note_top = rect.top() + 7.0 + text.size().y + 2.0;
        painter.galley(egui::pos2(left, rect.top() + 7.0), text, TEXT_COLOR);
        if let Some(note) = note {
            painter.galley(egui::pos2(left, note_top), note, MUTED_TEXT_COLOR);
        }
        let button = egui::Rect::from_center_size(
            egui::pos2(rect.right() - button_width / 2.0, rect.center().y),
            egui::vec2(button_width, LINE_HEIGHT),
        );
        let builder = egui::UiBuilder::new().max_rect(button);
        let clicked = use_button(&mut ui.new_child(builder), sentence, version);
        action = action.or(clicked);
    }
    action
}

#[cfg(test)]
#[path = "rewrite_strip_tests.rs"]
mod tests;
