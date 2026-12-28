//! Where the strip with the other versions of a sentence goes.

/// Space between the strip and the edge of the app's window.
pub const MARGIN: f32 = 10.0;
/// The title bar and the toolbar, which the strip leaves free.
const TITLE_BAR: f32 = 44.0;

/// The frames of the last read. They are never kept, because windows and text boxes change.
///
/// The strip can use the corners of the app's window that leave the line at the cursor free.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StripPlace {
    pub window: egui::Rect,
    /// The line at the cursor. Its height also decides how much space below it stays free.
    pub line: egui::Rect,
}

impl StripPlace {
    pub fn translate(self, by: egui::Vec2) -> Self {
        Self {
            window: self.window.translate(by),
            line: self.line.translate(by),
        }
    }

    /// The greatest height that [`Self::find`] can place.
    pub fn room(&self, viewport: egui::Rect) -> f32 {
        let window = self.window.intersect(viewport);
        let below = window.bottom() - MARGIN - self.line.bottom() - self.line.height();
        let above = self.line.top() - window.top() - TITLE_BAR;
        // The strip may not touch the line.
        below
            .min(window.height() - MARGIN)
            .max(above.min(window.height() - TITLE_BAR))
            - 1.0
    }

    /// The lower right corner, or the upper right one when the cursor is in the way. `None` when
    /// neither has room, or when the frames do not belong together.
    pub fn find(&self, viewport: egui::Rect, size: egui::Vec2) -> Option<egui::Rect> {
        if !self.window.contains(self.line.center()) {
            return None;
        }
        let window = self.window.intersect(viewport);
        let left = window.right() - MARGIN - size.x;
        let lower = egui::pos2(left, window.bottom() - MARGIN - size.y);
        let upper = egui::pos2(left, window.top() + TITLE_BAR);
        // The next word can start a new line.
        let typed = self.line.top()..=self.line.bottom() + self.line.height();
        [lower, upper]
            .map(|min| egui::Rect::from_min_size(min, size))
            .into_iter()
            .find(|rect| {
                window.contains_rect(*rect)
                    && (rect.bottom() < *typed.start() || rect.top() > *typed.end())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: egui::Rect =
        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1000.0, 800.0));
    const SIZE: egui::Vec2 = egui::vec2(400.0, 150.0);

    fn find(line_top: f32) -> Option<egui::Rect> {
        StripPlace {
            window: egui::Rect::from_min_max(egui::pos2(100.0, 100.0), egui::pos2(700.0, 600.0)),
            line: egui::Rect::from_min_size(egui::pos2(120.0, line_top), egui::vec2(8.0, 20.0)),
        }
        .find(SCREEN, SIZE)
    }

    #[test]
    fn it_leaves_the_line_at_the_cursor_and_the_next_one_free() {
        let lower = egui::Rect::from_min_size(egui::pos2(290.0, 440.0), SIZE);
        let upper = egui::Rect::from_min_size(egui::pos2(290.0, 144.0), SIZE);
        assert_eq!(find(200.0), Some(lower));
        assert_eq!(find(399.0), Some(lower));
        assert_eq!(find(401.0), Some(upper));
        assert_eq!(find(570.0), Some(upper));
    }

    #[test]
    fn the_room_is_what_find_can_place() {
        for line_top in [150.0, 200.0, 350.0, 401.0, 570.0] {
            let place = StripPlace {
                window: egui::Rect::from_min_max(
                    egui::pos2(100.0, 100.0),
                    egui::pos2(700.0, 900.0),
                ),
                line: egui::Rect::from_min_size(egui::pos2(120.0, line_top), egui::vec2(8.0, 20.0)),
            };
            let room = place.room(SCREEN);
            let finds = |height| place.find(SCREEN, egui::vec2(400.0, height)).is_some();
            assert!(finds(room) && !finds(room + 2.0), "{line_top} {room}");
        }
    }

    #[test]
    fn it_stays_on_the_screen_and_gives_up_without_room() {
        let mut place = StripPlace {
            window: egui::Rect::from_min_max(egui::pos2(600.0, 300.0), egui::pos2(1400.0, 1200.0)),
            line: egui::Rect::from_min_size(egui::pos2(620.0, 350.0), egui::vec2(8.0, 20.0)),
        };
        let found = place.find(SCREEN, egui::vec2(380.0, 150.0)).unwrap();
        assert!(SCREEN.contains_rect(found));
        assert_eq!(place.find(SCREEN, SIZE), None);
        place.window.max.y = 480.0;
        assert_eq!(place.find(SCREEN, egui::vec2(380.0, 150.0)), None);
    }

    #[test]
    fn it_follows_the_window_and_the_growing_box() {
        let rect = |x, y, width, height| {
            egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(width, height))
        };
        let small = egui::vec2(200.0, 100.0);
        let find = |window, line| StripPlace { window, line }.find(SCREEN, small);
        let line = rect(120.0, 200.0, 8.0, 20.0);
        // Wider, narrower, moved, full screen.
        for window in [
            rect(100.0, 100.0, 700.0, 500.0),
            rect(100.0, 100.0, 300.0, 500.0),
            rect(110.0, 150.0, 700.0, 500.0),
            SCREEN,
        ] {
            let found = find(window, line).unwrap();
            let corner = window.max - egui::Vec2::splat(MARGIN);
            assert_eq!(found.max, corner, "{window}");
        }
        // Each new line in the box moves the cursor down, until it reaches the strip.
        let window = rect(100.0, 100.0, 700.0, 500.0);
        for top in (200..=570).step_by(10) {
            let line = rect(120.0, top as f32, 8.0, 20.0);
            let found = find(window, line).unwrap();
            assert!(!found.y_range().intersects(line.y_range()), "{top}");
            assert!(window.contains_rect(found), "{top}");
        }
    }

    #[test]
    fn a_missing_frame_has_no_place() {
        let line = egui::Rect::from_min_size(egui::pos2(120.0, 200.0), egui::vec2(8.0, 20.0));
        let place = |window| StripPlace { window, line }.find(SCREEN, egui::vec2(20.0, 20.0));
        assert_eq!(place(egui::Rect::ZERO), None);
        assert_eq!(place(egui::Rect::NOTHING), None);
        assert_eq!(place(egui::Rect::NAN), None);
        let other_screen =
            egui::Rect::from_min_max(egui::pos2(1100.0, 0.0), egui::pos2(1900.0, 800.0));
        assert_eq!(place(other_screen), None);
    }
}
