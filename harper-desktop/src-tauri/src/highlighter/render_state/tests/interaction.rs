//! Marks and the popup as a user meets them: painted shapes, pointer positions, and clicks.

use super::*;
use std::cell::RefCell;

use harper_llm::fix_all::{LlmSentence, LlmState, TextEdit};

use crate::rule_chinese::rule_chinese;

/// Runs one frame of the window `SCREENS[window]` at a display scale.
fn frame(
    state: &mut RenderState,
    context: &egui::Context,
    window: usize,
    scale: f32,
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let mut input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            SCREENS[window].size(),
        )),
        events,
        ..Default::default()
    };
    input
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .native_pixels_per_point = Some(scale);
    context
        .run_ui(input, |ui| state.render(ui, &SCREENS, window))
        .shapes
}

/// One overlay window on the built-in display.
struct Overlay {
    state: RenderState,
    context: egui::Context,
}

impl Overlay {
    fn new(state: RenderState) -> Self {
        Self {
            state,
            context: super::super::super::fonts::context(),
        }
    }

    /// The painted texts and their bounds, after the layout has settled.
    fn texts(&mut self) -> Vec<(String, egui::Rect)> {
        let mut texts = Vec::new();
        for _ in 0..4 {
            texts.clear();
            for shape in self.frame(Vec::new()) {
                collect_texts(&shape.shape, &mut texts);
            }
        }
        texts
            .iter()
            .map(|text| (text.galley.text().to_owned(), text.visual_bounding_rect()))
            .collect()
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        frame(&mut self.state, &self.context, 0, 1.0, events)
    }

    fn shows(&mut self, text: &str) -> bool {
        self.texts().iter().any(|(painted, _)| painted == text)
    }

    fn find(&mut self, text: &str) -> egui::Rect {
        let texts = self.texts();
        let Some((_, rect)) = texts.iter().find(|(painted, _)| painted == text) else {
            panic!("{text:?} is not in {texts:?}");
        };
        *rect
    }

    fn click(&mut self, text: &str) {
        let pos = self.find(text).center();
        assert_eq!(self.state.hit_target_at_pos(pos), HitTarget::Popup);
        for pressed in [true, false] {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }
}

fn lint_in(rect: Rect) -> ActionableLint {
    let mut lint = lint_at(0.0);
    lint.rect = rect;
    lint
}

#[test]
fn marks_are_painted_where_they_can_be_clicked_at_every_scale() {
    let rects = [
        Rect::new(100.25, 100.5, 40.0, 17.5),
        Rect::new(60.0, 118.0, 25.0, 17.5),
        Rect::new(-2900.0, -300.0, 30.0, 12.0),
    ];
    for scale in [1.0, 1.5, 2.0] {
        for (window, screen) in SCREENS.iter().enumerate() {
            let mut state = state(rects.map(lint_in).into());
            let context = egui::Context::default();
            let painted: Vec<egui::Rect> = frame(&mut state, &context, window, scale, Vec::new())
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect) => Some(rect.rect.translate(screen.min.to_vec2())),
                    _ => None,
                })
                .collect();

            assert_eq!(context.pixels_per_point(), scale);
            for (index, rect) in rects.iter().map(rect_bounds).enumerate() {
                let mut underline = rect;
                underline.min.y = rect.max.y - 2.0;
                for expected in [rect, underline] {
                    assert!(
                        painted.iter().any(|painted| {
                            (painted.min - expected.min).length() < 0.01
                                && (painted.max - expected.max).length() < 0.01
                        }),
                        "{expected:?} is not in {painted:?}"
                    );
                }
                for pos in [rect.min, rect.center(), rect.max] {
                    assert_eq!(state.hit_target_at_pos(pos), HitTarget::Lint(index));
                }
            }
        }
    }
}

#[test]
fn a_click_picks_the_mark_under_the_pointer() {
    // The bounds of an error that wraps cover both of its lines. The last mark is one line below.
    let state = state(vec![
        lint_in(Rect::new(50.0, 100.0, 400.0, 40.0)),
        lint_in(Rect::new(100.0, 120.0, 40.0, 20.0)),
        lint_in(Rect::new(100.0, 140.0, 40.0, 20.0)),
    ]);

    for (x, y, expected) in [
        (300.0, 130.0, HitTarget::Lint(0)),
        (110.0, 130.0, HitTarget::Lint(1)),
        (110.0, 139.0, HitTarget::Lint(1)),
        (110.0, 141.0, HitTarget::Lint(2)),
        (110.0, 161.5, HitTarget::Lint(2)),
        (110.0, 163.0, HitTarget::None),
    ] {
        assert_eq!(state.hit_target_at_pos(egui::pos2(x, y)), expected);
    }
}

#[test]
fn the_popup_stays_on_the_screen_of_its_mark_and_covers_marks_below() {
    for (window, screen) in SCREENS.iter().enumerate() {
        let inner = screen.shrink2(egui::vec2(20.0, 10.0));
        for corner in [
            inner.left_top(),
            inner.right_top(),
            inner.left_bottom(),
            inner.right_bottom(),
        ] {
            let mark = egui::Rect::from_center_size(corner, egui::vec2(40.0, 20.0));
            let at = |rect: egui::Rect| {
                lint_in(Rect::new(rect.min.x.into(), rect.min.y.into(), 40.0, 20.0))
            };
            let mut state = state(vec![at(mark)]);
            state.open_popup(Some(0), || None);
            let contexts = [egui::Context::default(), egui::Context::default()];
            for _ in 0..4 {
                for (index, context) in contexts.iter().enumerate() {
                    frame(&mut state, context, index, 2.0, Vec::new());
                }
            }

            let popup = state.popup_layout().expect("the popup is drawn");
            for card in [popup.list, popup.flyout] {
                assert!(screen.contains_rect(card), "{card:?} leaves {screen:?}");
                assert!(!card.intersects(mark), "{card:?} hides {mark:?}");
            }
            assert_eq!(popup_window(&SCREENS, &state.lints()[0].rect), Some(window));

            let covered = egui::Rect::from_center_size(popup.list.center(), mark.size());
            state.last_lints.as_mut().unwrap().push(at(covered));
            assert_eq!(state.hit_target_at_pos(covered.center()), HitTarget::Popup);
            state.close_popup();
            assert_eq!(
                state.hit_target_at_pos(covered.center()),
                HitTarget::Lint(1)
            );
        }
    }
}

#[test]
fn the_close_button_closes_the_popup_and_frees_its_area() {
    let mut overlay = Overlay::new(state(vec![lint_at(100.0)]));
    overlay.state.open_popup(Some(0), || None);
    let pos = overlay.find("×").center();

    overlay.click("×");

    assert!(!overlay.shows("×"));
    assert_eq!(overlay.state.hit_target_at_pos(pos), HitTarget::None);
    assert_eq!(
        overlay.state.hit_target_at_pos(egui::pos2(110.0, 110.0)),
        HitTarget::Lint(0)
    );
}

#[test]
fn the_popup_of_a_local_lint_adds_the_ai_reason_when_it_arrives() {
    let answer = Rc::new(RefCell::new(None));
    let ai = answer.clone();
    let spelling = |x| {
        let mut lint = lint_at(x);
        lint.rule_name = "SpellCheck".to_owned();
        lint
    };
    let mut state = state(vec![spelling(100.0)]);
    state.matching_ai_lint = Box::new(move |text, lint| {
        assert_eq!((text, lint.span), ("teh word", Span::new(0, 3)));
        ai.borrow().clone()
    });
    state.open_popup(Some(0), || None);
    let mut overlay = Overlay::new(state);
    let chinese = rule_chinese("SpellCheck").unwrap();
    assert!(overlay.shows("Example message"));
    assert!(overlay.shows(chinese));
    assert!(!overlay.shows("AI → the"));

    let mut lint = lint_at(100.0).lint;
    lint.suggestions = vec![Suggestion::ReplaceWith("the".chars().collect())];
    lint.message = "The \"h\" comes before the \"e\".\n字母 h 在 e 前面。".to_owned();
    *answer.borrow_mut() = Some(AiLint {
        lint: lint.clone(),
        source: None,
    });
    // An AI lint for another word arrives too, before the lint of the popup.
    let lints = || {
        let mut other = lint_at(200.0);
        other.rule_name = LLM_ORIGIN_TAG.to_owned();
        other.lint.span = Span::new(4, 8);
        vec![other, spelling(100.0)]
    };
    assert!(overlay.state.set_lints(lints()));
    assert!(!overlay.state.set_lints(lints()));
    assert_eq!(overlay.state.highlighted_lint, Some(1));

    for text in ["Example message", "AI → the", &lint.message] {
        assert!(overlay.shows(text), "{text}");
    }
    // The AI reason has its own Chinese line.
    assert!(!overlay.shows(chinese));
    overlay.click("×");
    assert!(overlay.state.ai_lint.is_none());
}

#[test]
fn the_popup_of_an_ai_lint_shows_its_reason_once() {
    let mut lint = lint_at(100.0);
    lint.rule_name = LLM_ORIGIN_TAG.to_owned();
    let mut state = state(vec![lint]);
    let source = Rc::new(RefCell::new(None));
    let answer = source.clone();
    state.matching_ai_lint = Box::new(move |_, lint| {
        let (lint, source) = (lint.clone(), answer.borrow().clone());
        Some(AiLint { lint, source })
    });
    state.open_popup(Some(0), || None);
    let mut overlay = Overlay::new(state);
    let starting_with = |overlay: &mut Overlay, start: &str| {
        let texts = overlay.texts();
        texts
            .iter()
            .filter(|(text, _)| text.starts_with(start))
            .count()
    };
    assert_eq!(starting_with(&mut overlay, "Example message"), 1);
    assert_eq!(starting_with(&mut overlay, "AI →"), 0);
    assert_eq!(starting_with(&mut overlay, "From"), 0);

    // With more than one service, the card says who answered.
    for (local, text) in [(true, "From My model"), (false, "From My model (cloud)")] {
        let name = "My model".to_owned();
        *source.borrow_mut() = Some(crate::ai_services::AiSource { name, local });
        assert!(overlay.state.update_ai_lint());
        assert!(overlay.shows(text));
        assert_eq!(starting_with(&mut overlay, "Example message"), 1);
        assert_eq!(starting_with(&mut overlay, "AI →"), 0);
    }
}

const TEXT: &str = "你好 👩‍💻 teh dog runz.";
const REASON: &str = "The verb does not agree (一致) with \"dog\" \
                      (主谓一致：主语是单数，动词也要用单数形式).";

/// Two errors in `TEXT` with one fix each, and the edits that "Fix all" writes.
fn fixable(plan: fn(&str, &[VisibleLint]) -> FixAllList) -> (Overlay, Rc<RefCell<Vec<TextEdit>>>) {
    let written = Rc::new(RefCell::new(Vec::new()));
    let mut state = state(fixable_lints(&written));
    state.plan_fix_all = Box::new(plan);
    state.open_popup(Some(0), || None);
    (Overlay::new(state), written)
}

fn fixable_lints(written: &Rc<RefCell<Vec<TextEdit>>>) -> Vec<ActionableLint> {
    [
        ("teh", "the", "SpellCheck"),
        ("runz", "runs", LLM_ORIGIN_TAG),
    ]
    .map(|(old, new, rule_name)| {
        let start = TEXT[..TEXT.find(old).unwrap()].chars().count();
        let mut lint = lint_at(100.0 + 10.0 * start as f64);
        lint.rule_name = rule_name.to_owned();
        lint.source_text = TEXT.to_owned();
        lint.lint.span = Span::new(start, start + old.len());
        lint.lint.suggestions = vec![Suggestion::ReplaceWith(new.chars().collect())];
        lint.lint.message = REASON.to_owned();
        let written = written.clone();
        lint.with_fix_all(move |edits| written.borrow_mut().extend(edits))
    })
    .into()
}

fn ready(text: &str, visible: &[VisibleLint]) -> FixAllList {
    let sentence = LlmSentence {
        span: Span::new(0, text.chars().count()),
        text: text.to_owned(),
        checked: true,
    };
    let llm = LlmState::Available {
        sentences: vec![sentence],
    };
    crate::fix_all::plan(text, visible, vec![], &llm, false)
}

#[test]
fn fix_all_previews_mixed_text_and_writes_it_only_after_a_later_apply() {
    let (mut overlay, written) = fixable(ready);

    overlay.click("See all 2 places");
    assert!(overlay.shows("2 changes"));
    assert!(overlay.shows("你好 👩‍💻 tehthe dog runzruns."));
    assert!(overlay.shows("runz → runs"));
    assert!(overlay.shows(REASON));
    let chinese = rule_chinese("SpellCheck").unwrap();
    assert!(overlay.shows("teh → the"));
    assert!(overlay.shows(&format!("{REASON}\n{chinese}")));

    // Keep the preview new, however slow this test runs.
    overlay.state.fix_all_opened.0 = Instant::now() + Duration::from_secs(60);
    overlay.click("Make all 2 changes");
    overlay.click("Select none");
    overlay.click("runz → runs");
    assert!(written.borrow().is_empty());
    assert!(overlay.shows("Make all 2 changes"));

    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    overlay.click("Make all 2 changes");
    let fixed = written.borrow().iter().rev().fold(TEXT.to_owned(), |t, e| {
        harper_llm::fix_all::apply_edit(&t, e)
    });
    assert_eq!(fixed, "你好 👩‍💻 the dog runs.");
    assert!(!overlay.shows("Make all 2 changes"));
    assert!(overlay.state.popup_layout().is_none());
}

#[test]
fn fix_all_writes_only_the_ticked_changes() {
    let (mut overlay, written) = fixable(ready);
    overlay.click("See all 2 places");
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();

    overlay.click("Select none");
    assert!(
        !overlay
            .texts()
            .iter()
            .any(|(text, _)| text.starts_with("Make"))
    );
    overlay.click("Select all");
    // A click on the reason counts too.
    overlay.click(REASON);
    assert!(overlay.shows("你好 👩‍💻 tehthe dog runz."));

    overlay.click("Make 1 of 2 changes");
    let written = written.borrow();
    assert_eq!(written.len(), 1);
    assert_eq!(written[0].text, "the");
}

#[test]
fn a_fix_all_card_stays_next_to_the_text_and_on_the_screen() {
    let screen = SCREENS[0].height();
    for (y, on_top) in [
        (100.0, false),
        (screen - 40.0, true),
        (screen + 100.0, true),
    ] {
        let (mut overlay, _) = fixable(ready);
        overlay.click("See all 2 places");
        for lint in overlay.state.last_lints.as_mut().unwrap() {
            lint.rect.y = y as f64;
        }
        overlay.texts();

        let lint = overlay.state.lints()[0].rect;
        let card = overlay.state.popup_layout().unwrap().list;
        assert!(card.top() > 0.0 && card.bottom() < screen, "{card:?}");
        if y < screen {
            let gap = if on_top {
                y - card.bottom()
            } else {
                card.top() - (lint.y + lint.height) as f32
            };
            assert!((0.0..5.0).contains(&gap), "{y}: {card:?}");
        }
    }
}

#[test]
fn a_short_fix_all_card_fits_above_the_text_on_a_low_screen() {
    let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 480.0));
    let anchor = Rect::new(100.0, 335.0, 40.0, 20.0);
    let context = super::super::super::fonts::context();
    let mut card = egui::Rect::NOTHING;
    for _ in 0..4 {
        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            card =
                render_fix_all_card(ui, &anchor, viewport, &mut FixAllList::default(), 1, false).1;
        });
    }
    let gap = 335.0 - card.bottom();
    let below = card.top() - 355.0;
    assert!(
        (0.0..5.0).contains(&gap) || (0.0..5.0).contains(&below),
        "{card:?}"
    );
}

#[test]
fn an_open_list_takes_ai_answers_but_no_click_meant_for_the_old_one() {
    let (mut overlay, written) = fixable(|text, visible| {
        let sentence = LlmSentence {
            span: Span::new(0, text.chars().count()),
            text: text.to_owned(),
            checked: visible.len() == 2,
        };
        let sentences = vec![sentence];
        crate::fix_all::plan(
            text,
            visible,
            vec![],
            &LlmState::Available { sentences },
            false,
        )
    });
    let local = || fixable_lints(&written).into_iter().take(1).collect();
    let running = "The AI check is still running. New changes appear here. Sentences left: 1";
    overlay.state.set_lints(local());
    overlay.state.open_popup(Some(0), || None);
    overlay.state.preview_fix_all(0);
    assert!(overlay.shows(running));
    assert!(overlay.shows("Found 1 so far"));
    assert!(overlay.shows("Make 1 changes now"));
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    assert!(!overlay.state.set_lints(local()));

    assert!(overlay.state.set_lints(fixable_lints(&written)));
    assert!(overlay.state.fix_all_opened.0.elapsed() < APPLY_DELAY);
    assert!(!overlay.shows(running));
    assert!(overlay.shows("runz → runsNew"));

    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    overlay.click("Make all 2 changes");
    assert_eq!(written.borrow().len(), 2);
}

#[test]
fn an_error_with_several_fixes_joins_the_changes_once_one_is_picked() {
    let (mut overlay, written) = fixable(ready);
    let lint = &mut overlay.state.last_lints.as_mut().unwrap()[1].lint;
    lint.suggestions
        .push(Suggestion::ReplaceWith("ran".chars().collect()));
    overlay.click("See all 2 places");
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    assert!(overlay.shows("2 in all, 1 for you to check"));
    assert!(overlay.shows("Not changed automatically: 1"));

    overlay.click("ran");
    assert!(overlay.shows("2 changes"));
    assert!(overlay.state.fix_all_opened.0.elapsed() < APPLY_DELAY);
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    overlay.click("runz → ran");
    assert!(overlay.shows("Make all 1 changes"));
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    overlay.click("runs");
    overlay.state.fix_all_opened.0 = Instant::now().checked_sub(APPLY_DELAY).unwrap();
    overlay.click("Make all 2 changes");

    assert_eq!(written.borrow()[1].text, "runs");
}

#[test]
fn a_change_of_only_spaces_is_put_into_words() {
    let (mut overlay, _) = fixable(ready);
    let lint = &mut overlay.state.last_lints.as_mut().unwrap()[0].lint;
    lint.span = Span::new(lint.span.end, lint.span.end + 1);
    lint.suggestions = vec![Suggestion::ReplaceWith(vec![' ', ' '])];

    overlay.click("See all 2 places");

    assert!(overlay.shows("a space → 2 spaces"));
}

#[test]
fn an_unchanged_fix_all_card_stops_repainting() {
    let (mut overlay, _) = fixable(ready);
    overlay.click("See all 2 places");
    overlay.state.fix_all_opened.0 = Instant::now();
    overlay.texts();
    std::thread::sleep(Duration::from_millis(400));

    let settled = (0..20).any(|_| {
        overlay.frame(Vec::new());
        !overlay.context.has_requested_repaint()
    });
    assert!(settled);
}

/// The strip in one app, and what a click on a version does.
struct ReplacingStrip {
    state: RenderState,
    clicks: Rc<RefCell<Vec<(String, StripAction)>>>,
    writes: Rc<RefCell<Vec<TextEdit>>>,
}

impl ReplacingStrip {
    fn new() -> Self {
        let mut state = state(Vec::new());
        let clicks = Rc::new(RefCell::new(Vec::new()));
        let clicked = clicks.clone();
        state.strip_clicked = Box::new(move |app_id, action| {
            clicked.borrow_mut().push((app_id.to_owned(), action));
        });
        Self {
            state,
            clicks,
            writes: Rc::default(),
        }
    }

    /// Reads the editor again. `accepts` is whether a write can start.
    fn read(&mut self, accepts: bool) {
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let strip = Strip {
            app_id: "org.example.Chat".to_owned(),
            place: StripPlace {
                window: area,
                line: egui::Rect::from_min_size(egui::pos2(20.0, 80.0), egui::vec2(8.0, 18.0)),
            },
            content: StripContent::Open {
                view: crate::rewrite_worker::RewriteView {
                    span: Span::new(4, 14),
                    sentence: "It is late".to_owned(),
                    state: crate::rewrite_worker::RewriteState::Waiting,
                },
                among_others: true,
            },
        };
        let writes = self.writes.clone();
        let write = move |edit| {
            writes.borrow_mut().push(edit);
            accepts
        };
        self.state.set_strip(Some(strip), Some(Box::new(write)));
    }

    fn click(&mut self) {
        self.state.replace_sentence("It\u{2019}s late".to_owned());
    }
}

#[test]
fn a_version_counts_as_used_only_after_its_write() {
    let mut strip = ReplacingStrip::new();
    strip.read(true);
    strip.click();
    strip.read(true);
    strip.click();
    let edit = TextEdit {
        span: Span::new(4, 14),
        text: "It\u{2019}s late".to_owned(),
    };
    assert_eq!(
        *strip.writes.borrow(),
        [edit],
        "the second click is ignored"
    );
    assert!(strip.clicks.borrow().is_empty());

    assert!(strip.state.write_ended(Ok(()), Instant::now()));
    let used = StripAction::Replace("It\u{2019}s late".to_owned());
    let expected = [("org.example.Chat".to_owned(), used)];
    assert_eq!(*strip.clicks.borrow(), expected);
    assert!(!strip.state.write_ended(Ok(()), Instant::now()));
    assert_eq!(strip.clicks.borrow().len(), 1);
}

#[test]
fn a_failed_replacement_says_whether_the_text_may_have_changed() {
    let note =
        "Not replaced. Your text is unchanged. Did the text, the app or the input source change?";
    let warning = "Harper stopped because it could not confirm (确认) a change. Some changes may already be made. Check your text.";
    for failure in [
        WriteFailure::NotWritten,
        WriteFailure::PictureInText,
        WriteFailure::MayHaveWritten,
    ] {
        let may_have_written = failure == WriteFailure::MayHaveWritten;
        let mut strip = ReplacingStrip::new();
        // Another write is not finished, so this click does nothing.
        strip.read(false);
        strip.click();
        assert!(strip.state.replacing.is_none());
        strip.read(true);
        strip.click();
        strip.state.write_ended(Err(failure), Instant::now());
        assert!(strip.clicks.borrow().is_empty());
        assert!(strip.state.replacing.is_none());
        let mut overlay = Overlay::new(strip.state);
        assert_eq!(overlay.shows(note), !may_have_written);
        assert_eq!(overlay.shows(warning), may_have_written);
    }
}

#[test]
fn a_correction_refused_for_a_picture_says_that_nothing_was_changed() {
    let refused = "Nothing was changed. Your text has a picture or a file, and this fix could remove it. Please make the change yourself.";
    let unsure = "Harper stopped because it could not confirm (确认) a change. Some changes may already be made. Check your text.";
    for (failure, shown, other) in [
        (WriteFailure::PictureInText, refused, unsure),
        (WriteFailure::NotWritten, unsure, refused),
        (WriteFailure::MayHaveWritten, unsure, refused),
    ] {
        let mut overlay = Overlay::new(state(Vec::new()));
        assert!(overlay.state.write_ended(Err(failure), Instant::now()));
        assert!(overlay.shows(shown), "{failure:?}");
        assert!(!overlay.shows(other), "{failure:?}");
    }
}
