use super::*;
use harper_core::Span;

const SENTENCE: &str = "The thing that I want to tell you is that the meeting has been moved.";

fn place(width: f32) -> StripPlace {
    StripPlace {
        window: egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 600.0)),
        line: egui::Rect::from_min_size(egui::pos2(20.0, 80.0), egui::vec2(8.0, 18.0)),
    }
}

fn open(state: RewriteState) -> StripContent {
    StripContent::Open {
        view: RewriteView {
            span: Span::new(0, SENTENCE.len()),
            sentence: SENTENCE.to_owned(),
            state,
        },
        among_others: false,
    }
}

fn ready() -> StripContent {
    let version = |text: &str| {
        Some(Rewrite {
            text: text.to_owned(),
            note: "A short note.".to_owned(),
        })
    };
    open(RewriteState::Ready {
        formal: version("I would like to inform you that the meeting has moved."),
        casual: version("Just so you know, the meeting moved."),
    })
}

struct Screen {
    context: egui::Context,
    strip: StripState,
    width: f32,
    now: Instant,
    cards: Vec<egui::Rect>,
}

struct Frame {
    action: Option<StripAction>,
    bounds: Option<egui::Rect>,
    /// Every visible text and where it is.
    texts: Vec<(String, egui::Rect)>,
}

impl Frame {
    fn find(&self, text: &str) -> Option<egui::Rect> {
        self.texts
            .iter()
            .find_map(|(shown, rect)| (shown == text).then_some(*rect))
    }
}

impl Screen {
    fn new(width: f32) -> Self {
        Self {
            context: fonts::context(),
            strip: StripState::default(),
            width,
            now: Instant::now(),
            cards: Vec::new(),
        }
    }

    fn frame(&mut self, content: &StripContent, events: Vec<egui::Event>) -> Frame {
        let input = egui::RawInput {
            screen_rect: Some(place(self.width).window),
            events,
            ..Default::default()
        };
        let mut result = (None, None);
        let output = self.context.clone().run_ui(input, |ui| {
            result = self
                .strip
                .render(ui, &place(self.width), content, &self.cards, self.now);
        });
        let texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.opacity_factor > 0.0 => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    Some((text.galley.text().to_owned(), rect))
                }
                _ => None,
            })
            .collect();
        Frame {
            action: result.0,
            bounds: result.1,
            texts,
        }
    }

    fn settled(&mut self, content: &StripContent) -> Frame {
        self.frame(content, Vec::new());
        self.frame(content, Vec::new());
        self.frame(content, Vec::new())
    }

    fn click(&mut self, content: &StripContent, text: &str) -> Option<StripAction> {
        let pos = self.settled(content).find(text).expect(text).center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        self.frame(content, vec![egui::Event::PointerMoved(pos)]);
        self.frame(content, vec![button(true)]);
        self.frame(content, vec![button(false)]).action
    }
}

#[test]
fn both_versions_are_shown_whole_and_inside_the_bounds() {
    let mut screen = Screen::new(800.0);
    let frame = screen.settled(&ready());
    let bounds = frame.bounds.unwrap();
    assert!(bounds.bottom() <= 600.0 - MARGIN + 0.5, "{bounds}");
    assert!(bounds.width() <= MAX_WIDTH + 0.5, "{bounds}");
    for text in [
        "Formal",
        "I would like to inform you that the meeting has moved.",
        "Casual",
        "Just so you know, the meeting moved.",
        "A short note.",
    ] {
        let rect = frame.find(text).expect(text);
        assert!(bounds.contains_rect(rect), "{text}");
    }
}

#[test]
fn a_narrow_window_shows_one_version_at_a_time() {
    let mut screen = Screen::new(300.0);
    let casual = "Just so you know, the meeting moved.";
    assert_eq!(screen.settled(&ready()).find(casual), None);
    assert_eq!(screen.click(&ready(), "Casual"), None);
    assert!(screen.settled(&ready()).find(casual).is_some());
}

#[test]
fn one_missing_version_leaves_no_empty_row() {
    let content = open(RewriteState::Ready {
        formal: None,
        casual: Some(Rewrite {
            text: "Just so you know, the meeting moved.".to_owned(),
            note: String::new(),
        }),
    });
    for width in [800.0, 300.0] {
        let frame = Screen::new(width).settled(&content);
        assert_eq!(frame.find("Formal"), None);
        assert!(frame.find("Another way to say this sentence").is_some());
        assert!(frame.find("Just so you know, the meeting moved.").is_some());
    }
}

#[test]
fn it_is_measured_before_it_is_shown_and_stays_inside_its_bounds() {
    let mut screen = Screen::new(800.0);
    let failed = open(RewriteState::Failed);
    let first = screen.frame(&failed, Vec::new());
    assert_eq!(first.bounds, None);
    assert!(first.texts.is_empty());

    let frame = screen.settled(&failed);
    let bounds = frame.bounds.unwrap();
    assert!(bounds.width() <= MAX_WIDTH + 0.5, "{bounds}");
    assert_eq!(frame.texts.len(), 3);
    for (text, rect) in frame.texts {
        assert!(bounds.contains_rect(rect), "{text}");
    }
}

#[test]
fn the_buttons_open_fold_and_retry() {
    let mut screen = Screen::new(800.0);
    let folded = StripContent::Folded;
    assert_eq!(
        screen.click(&folded, "Formal · Casual"),
        Some(StripAction::Open)
    );
    assert_eq!(screen.click(&ready(), "Fold"), Some(StripAction::Fold));
    let failed = open(RewriteState::Failed);
    assert_eq!(screen.click(&failed, "Try again"), Some(StripAction::Retry));
    let waiting = screen.settled(&open(RewriteState::Waiting));
    assert_eq!(waiting.find("Try again"), None);
}

#[test]
fn the_natural_note_folds_by_itself_and_can_be_opened_again() {
    let note = "This sentence is already natural. No need to change it.";
    let content = open(RewriteState::Natural);
    let mut screen = Screen::new(800.0);
    assert!(screen.settled(&content).find(note).is_some());
    screen.now += NATURAL_TIME;
    let frame = screen.settled(&content);
    assert_eq!(frame.find(note), None);
    assert!(frame.find("Formal · Casual").is_some());

    screen.strip.opened();
    assert!(screen.settled(&content).find(note).is_some());
}

#[test]
fn a_long_answer_scrolls_inside_a_third_of_the_screen() {
    let long = Some(Rewrite {
        text: "word ".repeat(400),
        note: String::new(),
    });
    let content = open(RewriteState::Ready {
        formal: long.clone(),
        casual: long,
    });
    let bounds = Screen::new(800.0).settled(&content).bounds.unwrap();
    assert!(bounds.height() <= 200.5, "{bounds}");
}

#[test]
fn it_is_measured_again_when_the_window_gets_narrower_or_wider() {
    let mut screen = Screen::new(800.0);
    screen.settled(&ready());
    for width in [380.0, 300.0, 420.0, 800.0] {
        screen.width = width;
        assert_eq!(screen.frame(&ready(), Vec::new()).bounds, None);
        let bounds = screen.settled(&ready()).bounds.unwrap();
        let window = place(width).window;
        assert!((bounds.max - (window.max - egui::Vec2::splat(MARGIN))).length() < 1.0);
        assert!(window.contains_rect(bounds), "{width}: {bounds}");
    }
}

#[test]
fn a_short_strip_before_does_not_cut_off_the_versions() {
    for width in [800.0, 300.0] {
        let fresh = Screen::new(width).settled(&ready()).bounds.unwrap();
        for before in [StripContent::Folded, open(RewriteState::Waiting)] {
            let mut screen = Screen::new(width);
            screen.settled(&before);
            assert_eq!(screen.settled(&ready()).bounds, Some(fresh), "{before:?}");
        }
    }
    let mut screen = Screen::new(300.0);
    let content = |casual: &str| {
        let version = |text: &str| Rewrite {
            text: text.to_owned(),
            note: String::new(),
        };
        open(RewriteState::Ready {
            formal: Some(version("It moved.")),
            casual: Some(version(casual)),
        })
    };
    let long = content(&"some words ".repeat(20));
    let short = screen.settled(&long).bounds.unwrap();
    screen.click(&long, "Casual");
    let whole = screen.settled(&long).bounds.unwrap();
    assert!(whole.height() > short.height() + 80.0, "{short} {whole}");
}

#[test]
fn it_makes_way_for_a_card_in_the_same_place() {
    let mut screen = Screen::new(800.0);
    let bounds = screen.settled(&ready()).bounds.unwrap();
    screen.cards = vec![egui::Rect::from_min_size(
        bounds.min - egui::Vec2::splat(20.0),
        egui::Vec2::splat(30.0),
    )];
    let hidden = screen.settled(&ready());
    assert_eq!(hidden.bounds, None);
    assert!(hidden.texts.is_empty());
    screen.cards = vec![egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::Vec2::splat(30.0),
    )];
    assert_eq!(screen.settled(&ready()).bounds, Some(bounds));
}
