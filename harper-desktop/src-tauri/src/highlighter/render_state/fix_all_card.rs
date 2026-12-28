//! The preview that "Fix all" shows before it writes anything.

use egui::text::{LayoutJob, TextFormat};
use harper_llm::fix_all::PreviewPart;

use super::popup_layout::{ANCHOR_GAP, popup_layout};
use super::render_lint_card::{
    BUTTON_BACKGROUND, ButtonContent, DISMISS_BACKGROUND, MUTED_TEXT_COLOR, TEXT_COLOR,
    flyout_button, show_card,
};
use crate::{
    fix_all::{FixAllPlan, PlannedChange},
    rect::Rect,
    ui_text::{tr, tr_with},
};

const CARD_NAME: &str = "harper-fix-all-card";
const CARD_WIDTH: f32 = 340.0;
const CARD_HEIGHT: f32 = 360.0;
/// The space below the scrolled preview for the buttons.
const BUTTONS_HEIGHT: f32 = 40.0;
const MARGIN: f32 = 10.0;
const REMOVED_COLOR: egui::Color32 = egui::Color32::from_rgb(0xcf, 0x22, 0x2e);
const INSERTED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x11, 0x63, 0x29);
const INSERTED_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xda, 0xfb, 0xe1);

pub enum FixAllAction {
    Apply,
    Cancel,
}

/// Renders the preview card next to `anchor` and returns the picked action and the card bounds.
pub fn render_fix_all_card(
    ui: &mut egui::Ui,
    anchor: &Rect,
    viewport: egui::Rect,
    plan: &FixAllPlan,
    preview: u64,
) -> (Option<FixAllAction>, egui::Rect) {
    let size = egui::vec2(CARD_WIDTH, CARD_HEIGHT);
    let mut bounds = popup_layout(anchor, viewport, size, egui::Vec2::ZERO, 0.0).list;
    let last_height = ui
        .ctx()
        .memory(|memory| memory.area_rect(CARD_NAME))
        .map(|rect| rect.height());
    // Above the anchor, a card that is shorter than the limit must still end next to it.
    if bounds.bottom() <= anchor.y as f32
        && let Some(height) = last_height.filter(|height| *height < bounds.height())
    {
        bounds = bounds.translate(egui::vec2(
            0.0,
            anchor.y as f32 - ANCHOR_GAP - height - bounds.top(),
        ));
    }
    let ready = matches!(plan, FixAllPlan::Ready(list) if list.changes().next().is_some());

    // Each preview starts at the top, not where an earlier one was scrolled to.
    let card = show_card(ui.ctx(), CARD_NAME, preview, bounds, |ui| {
        let mut action = None;
        ui.add_space(MARGIN);
        egui::ScrollArea::vertical()
            .id_salt(preview)
            .max_height(bounds.height() - BUTTONS_HEIGHT - 2.0 * MARGIN)
            .show(ui, |ui| {
                indented(ui, |ui| render_plan(ui, plan));
            });
        ui.add_space(MARGIN);
        indented(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if ready
                    && flyout_button(
                        ui,
                        ButtonContent::Text(tr("Apply")),
                        DISMISS_BACKGROUND,
                        tr("Make these changes"),
                    )
                    .clicked()
                {
                    action = Some(FixAllAction::Apply);
                }
                if flyout_button(
                    ui,
                    ButtonContent::Text(tr("Cancel")),
                    BUTTON_BACKGROUND,
                    tr("Change nothing"),
                )
                .clicked()
                {
                    action = Some(FixAllAction::Cancel);
                }
            });
        });
        ui.add_space(MARGIN);
        action
    });

    let rect = card.response.rect;
    if last_height.is_none_or(|height| (height - rect.height()).abs() > 0.5) {
        ui.ctx().request_repaint();
    }

    (card.inner, rect)
}

fn indented(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    let width = ui.available_width() - 2.0 * MARGIN;
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(MARGIN as i8, 0))
        .show(ui, |ui| {
            ui.set_width(width);
            add_contents(ui);
        });
}

fn render_plan(ui: &mut egui::Ui, plan: &FixAllPlan) {
    let FixAllPlan::Ready(list) = plan else {
        title(ui, tr("The AI check is still running"));
        note(ui, tr("Close this and try again in a moment."));
        return;
    };

    let count = list.changes().count();
    match count {
        0 => title(ui, tr("Nothing to fix automatically")),
        1 => title(ui, tr("Fix all: 1 change")),
        _ => title(
            ui,
            &tr_with("Fix all: {count} changes", &[("count", &count.to_string())]),
        ),
    }
    for sentence in &list.sentences {
        ui.add_space(8.0);
        ui.add(egui::Label::new(sentence_job(&sentence.preview)).wrap());
    }
    if count > 0 {
        ui.add_space(8.0);
        ui.separator();
    }
    for change in list.changes() {
        ui.add_space(4.0);
        note(ui, &change_text(change));
    }
    if list.left > 0 {
        ui.add_space(8.0);
        note(
            ui,
            &tr_with(
                "Not included: {count} with no fix or more than one fix. Check them one by one.",
                &[("count", &list.left.to_string())],
            ),
        );
    }
}

fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).size(13.0).color(TEXT_COLOR));
}

fn note(ui: &mut egui::Ui, text: &str) {
    let text = egui::RichText::new(text).size(12.0).color(MUTED_TEXT_COLOR);
    ui.add(egui::Label::new(text).wrap());
}

/// "old → new: reason" as plain text. Harper's own reasons mark code with backticks.
fn change_text(change: &PlannedChange) -> String {
    let quoted = |text: &str| {
        if text.is_empty() {
            tr("nothing").to_owned()
        } else {
            format!("“{text}”")
        }
    };
    format!(
        "{} → {}: {}",
        quoted(&change.old),
        quoted(&change.edit.text),
        change.reason.replace('`', "")
    )
}

/// One changed sentence, with the removed text struck out and the inserted text marked.
fn sentence_job(parts: &[PreviewPart]) -> LayoutJob {
    let format = |color| TextFormat::simple(egui::FontId::proportional(13.0), color);
    let mut job = LayoutJob::default();
    for part in parts {
        let (text, format) = match part {
            PreviewPart::Same(text) => (text, format(TEXT_COLOR)),
            PreviewPart::Removed(text) => (
                text,
                TextFormat {
                    strikethrough: egui::Stroke::new(1.0_f32, REMOVED_COLOR),
                    ..format(REMOVED_COLOR)
                },
            ),
            PreviewPart::Inserted(text) => (
                text,
                TextFormat {
                    background: INSERTED_BACKGROUND,
                    ..format(INSERTED_COLOR)
                },
            ),
        };
        job.append(text, 0.0, format);
    }
    job
}
