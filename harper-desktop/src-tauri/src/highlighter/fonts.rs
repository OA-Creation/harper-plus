//! Native overlay fonts shared by highlighter windows.

#[cfg(target_os = "macos")]
use std::sync::LazyLock;

use egui::{Context, FontData, FontDefinitions, FontFamily, FontId};

const ATKINSON_REGULAR: &[u8] =
    include_bytes!("../../../static/fonts/atkinson/AtkinsonHyperlegible-Regular.ttf");
const ATKINSON_BOLD: &[u8] =
    include_bytes!("../../../static/fonts/atkinson/AtkinsonHyperlegible-Bold.ttf");
const REGULAR_FONT: &str = "Harper-Regular";
const BOLD_FAMILY: &str = "Harper Bold";
const BOLD_FONT: &str = "Harper-Bold";
#[cfg(target_os = "macos")]
const CHINESE_FONT: &str = "Harper-Chinese";

/// Loads macOS's installed San Francisco font without redistributing Apple's font files.
/// Uses its text optical size for the small popup UI. Other platforms, or Macs where the system
/// font cannot be read, use the bundled Atkinson Hyperlegible regular and bold faces instead.
fn platform_fonts() -> (FontData, FontData) {
    #[cfg(target_os = "macos")]
    {
        const SYSTEM_FONT: &str = "/System/Library/Fonts/SFNS.ttf";
        match std::fs::read(SYSTEM_FONT) {
            Ok(bytes) => {
                let mut font = FontData::from_owned(bytes);
                font.tweak.coords.push(b"opsz", 17.0);
                font.tweak.coords.push(b"wght", 400.0);
                let mut bold = font.clone();
                bold.tweak.coords.push(b"wght", 700.0);
                return (font, bold);
            }
            Err(error) => {
                eprintln!("Could not load {SYSTEM_FONT}; using Atkinson Hyperlegible: {error}")
            }
        }
    }

    (
        FontData::from_static(ATKINSON_REGULAR),
        FontData::from_static(ATKINSON_BOLD),
    )
}

/// Loads one of macOS's installed Chinese fonts. The reasons of the AI check can contain
/// Chinese, and no other font here has Chinese characters. PingFang is not listed: since
/// macOS 15 it has no stable path.
///
/// The file is large, so it is read once and shared by every window's context.
#[cfg(target_os = "macos")]
fn chinese_font() -> Option<FontData> {
    static BYTES: LazyLock<Option<Vec<u8>>> = LazyLock::new(|| {
        [
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/STHeiti Light.ttc",
        ]
        .into_iter()
        .find_map(|path| match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(error) => {
                eprintln!("Could not load {path}: {error}");
                None
            }
        })
    });
    BYTES.as_deref().map(FontData::from_static)
}

/// Whether the overlay has a font for Chinese text. Without one, its own text stays in English.
pub fn draws_chinese() -> bool {
    #[cfg(target_os = "macos")]
    return chinese_font().is_some();
    #[cfg(not(target_os = "macos"))]
    false
}

/// Creates an independent overlay context using San Francisco on macOS and Atkinson elsewhere.
///
/// Both default families use the platform face, including text styled as monospace in markdown.
/// The named bold family uses San Francisco's weight 700 or Atkinson's separate bold face.
/// Hack and egui's emoji fonts remain symbol fallbacks, and on macOS a Chinese font comes last.
/// Keep a separate context per window so each GPU gets its own atlas.
pub fn context() -> Context {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.remove("Ubuntu-Light");
    let (regular, bold) = platform_fonts();
    fonts
        .font_data
        .insert(REGULAR_FONT.to_owned(), regular.into());
    fonts.font_data.insert(BOLD_FONT.to_owned(), bold.into());

    let family = |primary: &str| {
        vec![
            primary.to_owned(),
            "Hack".to_owned(),
            "NotoEmoji-Regular".to_owned(),
            "emoji-icon-font".to_owned(),
        ]
    };
    fonts
        .families
        .insert(FontFamily::Proportional, family(REGULAR_FONT));
    fonts
        .families
        .insert(FontFamily::Monospace, family(REGULAR_FONT));
    fonts
        .families
        .insert(FontFamily::Name(BOLD_FAMILY.into()), family(BOLD_FONT));

    #[cfg(target_os = "macos")]
    if let Some(chinese) = chinese_font() {
        fonts
            .font_data
            .insert(CHINESE_FONT.to_owned(), chinese.into());
        for family in fonts.families.values_mut() {
            family.push(CHINESE_FONT.to_owned());
        }
    }

    let context = Context::default();
    context.set_fonts(fonts);
    context
}

/// Selects the platform face at weight 700, rather than egui's color-only `RichText::strong` styling.
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD_FAMILY.into()))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn overlay_fonts_draw_chinese_reasons() {
        let context = context();
        let _ = context.run_ui(egui::RawInput::default(), |ui| {
            for font in [FontId::proportional(12.0), bold(12.0)] {
                let galley = ui.painter().layout_no_wrap(
                    "逗号误连（复数）".to_owned(),
                    font,
                    egui::Color32::BLACK,
                );
                let glyphs = &galley.rows[0].glyphs;
                // A missing character is drawn as the same replacement glyph each time.
                assert!(glyphs.iter().all(|glyph| !glyph.uv_rect.is_nothing()));
                assert_ne!(glyphs[0].uv_rect.min, glyphs[1].uv_rect.min);
            }
        });
    }
}
