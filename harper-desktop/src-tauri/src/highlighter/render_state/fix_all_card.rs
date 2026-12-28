//! The list that "Fix all" shows before it writes anything.

use egui::text::{LayoutJob, TextFormat};
use harper_llm::fix_all::PreviewPart;

use super::super::fonts;
use super::popup_layout::popup_layout;
use super::render_lint_card::{
    DISMISS_BACKGROUND, DIVIDER_COLOR, HOVER_BACKGROUND, MUTED_TEXT_COLOR, PRIMARY_COLOR,
    TEXT_COLOR, dialog_button, hover_text, kind_title, show_card,
};
use crate::{
    fix_all::{FixAllList, FixAllPlan, PlannedChange},
    rect::Rect,
    ui_text::{tr, tr_with},
};

const CARD_NAME: &str = "harper-fix-all-card";
const CARD_WIDTH: f32 = 420.0;
const CARD_HEIGHT: f32 = 520.0;
/// The space above and below the scrolled list, for the title and the buttons.
const TITLE_HEIGHT: f32 = 44.0;
const BUTTONS_HEIGHT: f32 = 50.0;
const MARGIN: f32 = 14.0;
const CHECKBOX_SIZE: f32 = 15.0;
const CHECKBOX_BORDER: egui::Color32 = egui::Color32::from_rgb(0x6e, 0x77, 0x81);
const FOOTER_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xf6, 0xf8, 0xfa);
const REMOVED_COLOR: egui::Color32 = egui::Color32::from_rgb(0xcf, 0x22, 0x2e);
const INSERTED_COLOR: egui::Color32 = egui::Color32::from_rgb(0x11, 0x63, 0x29);
const INSERTED_BACKGROUND: egui::Color32 = egui::Color32::from_rgb(0xda, 0xfb, 0xe1);

pub enum FixAllAction {
    Apply,
    Cancel,
}

/// Renders the list next to `anchor`, updates which changes are selected, and returns the picked
/// action and the card bounds. A list that has `just_opened` ignores every click but Cancel, because
/// it can be the second one of a double click on the button that opened it.
pub fn render_fix_all_card(
    ui: &mut egui::Ui,
    anchor: &Rect,
    viewport: egui::Rect,
    plan: &mut FixAllPlan,
    preview: u64,
    just_opened: bool,
) -> (Option<FixAllAction>, egui::Rect) {
    let last_height = ui
        .ctx()
        .memory(|memory| memory.area_rect(CARD_NAME))
        .map(|rect| rect.height());
    let place = |height| {
        let size = egui::vec2(CARD_WIDTH, height);
        popup_layout(anchor, viewport, size, egui::Vec2::ZERO, 0.0).list
    };
    // The real height decides the place, so that a short card stays next to the text.
    let bounds = egui::Rect::from_min_size(
        place(last_height.unwrap_or(CARD_HEIGHT)).min,
        place(CARD_HEIGHT).size(),
    );

    // Each list starts at the top, not where an earlier one was scrolled to.
    let card = show_card(ui.ctx(), CARD_NAME, preview, bounds, |ui| {
        render_title(ui, plan, just_opened);
        let scrolled = egui::ScrollArea::vertical()
            .id_salt(preview)
            .max_height(bounds.height() - TITLE_HEIGHT - BUTTONS_HEIGHT - 2.0)
            .show(ui, |ui| match plan {
                FixAllPlan::Wait => indented(ui, |ui| {
                    note(ui, tr("Close this and try again in a moment."));
                    ui.add_space(MARGIN);
                }),
                FixAllPlan::Ready(list) => render_list(ui, list, just_opened),
            });
        let hidden = scrolled.content_size.y - scrolled.inner_rect.height();
        render_buttons(
            ui,
            plan,
            just_opened,
            hidden - scrolled.state.offset.y > 1.0,
        )
    });
    let rect = card.response.rect;
    if last_height.is_none_or(|height| (height - rect.height()).abs() > 0.5) {
        ui.ctx().request_repaint();
    }

    (card.inner, rect)
}

fn render_title(ui: &mut egui::Ui, plan: &mut FixAllPlan, just_opened: bool) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), TITLE_HEIGHT),
        egui::Sense::hover(),
    );
    let row = rect.shrink2(egui::vec2(MARGIN, 0.0));
    let label = |text: &str, size, color| {
        egui::Label::new(egui::RichText::new(text).size(size).color(color)).selectable(false)
    };
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(row)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
        |ui| {
            let FixAllPlan::Ready(list) = plan else {
                ui.add(label(tr("The AI check is still running"), 14.0, TEXT_COLOR));
                return;
            };
            let count = list.changes().count();
            let title = match count {
                0 => tr("Nothing to fix automatically").to_owned(),
                1 => tr("1 change").to_owned(),
                _ => tr_with("{count} changes", &[("count", &count.to_string())]),
            };
            ui.add(label(&title, 14.0, TEXT_COLOR));
            if count == 0 {
                return;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let all = list.changes().all(|change| change.selected);
                let text = tr(if all { "Select none" } else { "Select all" });
                let link = ui
                    .add(label(text, 12.0, PRIMARY_COLOR).sense(egui::Sense::click()))
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if link.clicked() && !just_opened {
                    list.select_all(!all);
                    ui.ctx().request_repaint();
                }
            });
        },
    );
}

fn render_list(ui: &mut egui::Ui, list: &mut FixAllList, just_opened: bool) {
    let mut toggled = None;
    for (sentence_index, sentence) in list.sentences.iter().enumerate() {
        divider(ui);
        ui.add_space(12.0);
        indented(ui, |ui| {
            ui.add(egui::Label::new(sentence_job(&sentence.preview)).wrap());
        });
        ui.add_space(4.0);
        for (change_index, change) in sentence.changes.iter().enumerate() {
            if change_row(ui, change).clicked() && !just_opened {
                toggled = Some((sentence_index, change_index));
            }
        }
        ui.add_space(6.0);
    }
    if let Some((sentence, change)) = toggled {
        list.toggle(sentence, change);
        ui.ctx().request_repaint();
    }
    if list.left > 0 {
        divider(ui);
        ui.add_space(8.0);
        indented(ui, |ui| {
            note(
                ui,
                &tr_with(
                    "Not included: {count} with no fix or more than one fix. Check them one by one.",
                    &[("count", &list.left.to_string())],
                ),
            );
        });
        ui.add_space(8.0);
    }
}

/// Renders one change with its checkbox and reason. A click anywhere on the row counts.
fn change_row(ui: &mut egui::Ui, change: &PlannedChange) -> egui::Response {
    let background = ui.painter().add(egui::Shape::Noop);
    let rect = ui
        .scope(|ui| {
            ui.add_space(5.0);
            indented(ui, |ui| {
                ui.horizontal_top(|ui| {
                    checkbox(ui, change.selected);
                    ui.add_space(9.0);
                    ui.vertical(|ui| {
                        if !change.selected {
                            ui.multiply_opacity(0.7);
                        }
                        change_heading(ui, change);
                        ui.add_space(2.0);
                        // Plain text. Harper's own reasons mark code with backticks.
                        note(ui, &change.reason.replace('`', ""));
                    });
                });
            });
            ui.add_space(5.0);
        })
        .response
        .rect;
    let id = ui
        .id()
        .with(("change", change.edit.span.start, change.edit.span.end));
    let response = ui
        .interact(rect, id, egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        let hover = egui::Shape::rect_filled(rect, 0.0, HOVER_BACKGROUND);
        ui.painter().set(background, hover);
    }
    hover_text(response, tr("Click to include or leave out this change"))
}

fn checkbox(ui: &mut egui::Ui, selected: bool) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(CHECKBOX_SIZE, CHECKBOX_SIZE + 2.0),
        egui::Sense::hover(),
    );
    let rect = egui::Rect::from_min_size(
        rect.min + egui::vec2(0.0, 2.0),
        egui::Vec2::splat(CHECKBOX_SIZE),
    );
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 3.0, PRIMARY_COLOR);
        let tick = [(3.5, 7.8), (6.3, 10.6), (11.5, 4.6)].map(|(x, y)| rect.min + egui::vec2(x, y));
        painter.line(
            tick.into(),
            egui::Stroke::new(1.7_f32, egui::Color32::WHITE),
        );
    } else {
        painter.rect_stroke(
            rect,
            3.0,
            egui::Stroke::new(1.3_f32, CHECKBOX_BORDER),
            egui::StrokeKind::Inside,
        );
    }
}

/// "old → new" on the left and the kind of error on the right.
fn change_heading(ui: &mut egui::Ui, change: &PlannedChange) {
    let kind = ui.painter().layout_no_wrap(
        kind_title(change.kind, change.from_ai),
        egui::FontId::proportional(11.0),
        MUTED_TEXT_COLOR,
    );
    let right = ui.max_rect().right();
    let bold = |format: TextFormat| TextFormat {
        font_id: fonts::bold(13.0),
        ..format
    };
    // A removed word can take the space next to it along. Only when nothing but spaces changes
    // are they shown.
    let (old, new) = (change.old.as_str(), change.edit.text.as_str());
    let shown = |text: &str| {
        if old.trim() == new.trim() || text.trim().is_empty() {
            format!("“{text}”")
        } else {
            text.trim().to_owned()
        }
    };
    let mut job = LayoutJob::default();
    if old.is_empty() {
        job.append(tr("added"), 0.0, plain(TEXT_COLOR));
        job.append(" ", 0.0, plain(TEXT_COLOR));
    } else {
        job.append(&shown(old), 0.0, bold(removed()));
        job.append(" → ", 0.0, plain(TEXT_COLOR));
    }
    if new.is_empty() {
        job.append(tr("removed"), 0.0, plain(TEXT_COLOR));
    } else {
        job.append(&shown(new), 0.0, bold(inserted()));
    }
    let label = ui
        .scope(|ui| {
            ui.set_max_width(ui.available_width() - kind.size().x - 10.0);
            ui.add(egui::Label::new(job).wrap().selectable(false))
        })
        .inner;
    let kind_pos = egui::pos2(right - kind.size().x, label.rect.top() + 1.0);
    ui.painter().galley(kind_pos, kind, MUTED_TEXT_COLOR);
}

fn render_buttons(
    ui: &mut egui::Ui,
    plan: &FixAllPlan,
    just_opened: bool,
    more_below: bool,
) -> Option<FixAllAction> {
    let mut action = None;
    egui::Frame::new()
        .fill(FOOTER_BACKGROUND)
        .corner_radius(egui::CornerRadius {
            sw: 7,
            se: 7,
            ..Default::default()
        })
        .show(ui, |ui| {
            divider(ui);
            ui.add_space(9.0);
            indented(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if let FixAllPlan::Ready(list) = plan {
                        let all = list.changes().count();
                        let selected = list.changes().filter(|change| change.selected).count();
                        let text = if selected == all {
                            "Make all {count} changes"
                        } else {
                            "Make {count} of {all} changes"
                        };
                        let text = tr_with(
                            text,
                            &[("count", &selected.to_string()), ("all", &all.to_string())],
                        );
                        if selected > 0
                            && dialog_button(
                                ui,
                                &text,
                                tr("Make the ticked changes"),
                                (PRIMARY_COLOR, egui::Color32::WHITE),
                            )
                            .clicked()
                            && !just_opened
                        {
                            action = Some(FixAllAction::Apply);
                        }
                    }
                    if dialog_button(
                        ui,
                        tr("Cancel"),
                        tr("Change nothing"),
                        (DISMISS_BACKGROUND, TEXT_COLOR),
                    )
                    .clicked()
                    {
                        action = Some(FixAllAction::Cancel);
                    }
                    if more_below {
                        note(ui, tr("Scroll down for more"));
                    }
                });
            });
            ui.add_space(9.0);
        });
    action
}

fn divider(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0.0, DIVIDER_COLOR);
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

fn note(ui: &mut egui::Ui, text: &str) {
    let text = egui::RichText::new(text).size(12.0).color(MUTED_TEXT_COLOR);
    ui.add(egui::Label::new(text).wrap().selectable(false));
}

fn plain(color: egui::Color32) -> TextFormat {
    TextFormat::simple(egui::FontId::proportional(13.0), color)
}

fn removed() -> TextFormat {
    TextFormat {
        strikethrough: egui::Stroke::new(1.0_f32, REMOVED_COLOR),
        ..plain(REMOVED_COLOR)
    }
}

fn inserted() -> TextFormat {
    TextFormat {
        background: INSERTED_BACKGROUND,
        ..plain(INSERTED_COLOR)
    }
}

/// One sentence, with the removed text struck out and the inserted text marked.
fn sentence_job(parts: &[PreviewPart]) -> LayoutJob {
    let mut job = LayoutJob::default();
    for part in parts {
        match part {
            PreviewPart::Same(text) => job.append(text, 0.0, plain(TEXT_COLOR)),
            PreviewPart::Removed(text) => job.append(text, 0.0, removed()),
            PreviewPart::Inserted(text) => job.append(text, 4.0, inserted()),
        }
    }
    job
}
