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
        // Read once and shared by both faces and every window's context.
        static BYTES: LazyLock<Option<Vec<u8>>> = LazyLock::new(|| {
            std::fs::read(SYSTEM_FONT)
                .inspect_err(|error| {
                    eprintln!("Could not load {SYSTEM_FONT}; using Atkinson Hyperlegible: {error}")
                })
                .ok()
        });
        if let Some(bytes) = BYTES.as_deref() {
            let mut font = FontData::from_static(bytes);
            font.tweak.coords.push(b"opsz", 17.0);
            font.tweak.coords.push(b"wght", 400.0);
            let mut bold = font.clone();
            bold.tweak.coords.push(b"wght", 700.0);
            return (font, bold);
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
            Ok(mut bytes) => {
                if use_line_box_of(&mut bytes, &platform_fonts().0.font).is_none() {
                    eprintln!("Could not align {path} with the main font");
                }
                Some(bytes)
            }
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

/// Gives `font` the line box of `main`, by changing the numbers in its header. egui centers the
/// line of a fallback font in the line of the main font, so a Chinese font with a large line gap
/// stands higher than the digits and English words next to it. egui's own `FontTweak` moves only
/// the characters, not their background and strikethrough.
///
/// A font without the expected tables stays as it is.
#[cfg(target_os = "macos")]
fn use_line_box_of(font: &mut [u8], main: &[u8]) -> Option<()> {
    // Font numbers are big-endian. A collection starts with the place of its first font.
    let u16_at = |bytes: &[u8], at: usize| {
        Some(u16::from_be_bytes(
            bytes.get(at..at + 2)?.try_into().unwrap(),
        ))
    };
    let u32_at = |bytes: &[u8], at: usize| {
        Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().unwrap()) as usize)
    };
    let table = |bytes: &[u8], tag: &[u8]| {
        let start = if bytes.starts_with(b"ttcf") {
            u32_at(bytes, 12)?
        } else {
            0
        };
        (0..usize::from(u16_at(bytes, start + 4)?))
            .map(|index| start + 12 + 16 * index)
            .find(|&record| bytes.get(record..record + 4) == Some(tag))
            .and_then(|record| u32_at(bytes, record + 8))
    };
    let units_per_em = |bytes: &[u8]| Some(f32::from(u16_at(bytes, table(bytes, b"head")? + 18)?));

    let scale = units_per_em(font)? / units_per_em(main)?;
    let (from, to) = (table(main, b"hhea")?, table(font, b"hhea")?);
    // The ascender, the descender and the line gap.
    for at in [4, 6, 8] {
        let value = f32::from(u16_at(main, from + at)?.cast_signed()) * scale;
        let value = (value.round() as i16).to_be_bytes();
        font.get_mut(to + at..to + at + 2)?.copy_from_slice(&value);
    }
    Some(())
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
    fn every_window_shares_one_copy_of_the_system_font() {
        let (first, second) = (platform_fonts(), platform_fonts());
        for font in [&first.1, &second.0, &second.1] {
            assert_eq!(font.font.as_ptr(), first.0.font.as_ptr());
        }
    }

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

    #[test]
    fn chinese_stands_on_the_baseline_of_digits() {
        let context = context();
        for pixels_per_point in [1.0, 2.0] {
            context.set_pixels_per_point(pixels_per_point);
            let _ = context.run_ui(egui::RawInput::default(), |_| {});
            let _ = context.run_ui(egui::RawInput::default(), |ui| {
                for size in [11.0, 12.0, 13.0, 14.0] {
                    for font in [FontId::proportional(size), bold(size)] {
                        let color = egui::Color32::BLACK;
                        let galley = ui.painter().layout_no_wrap("5口".to_owned(), font, color);
                        let glyphs = &galley.rows[0].glyphs;
                        // The background and the strikethrough follow this position too.
                        assert_eq!(glyphs[0].pos.y, glyphs[1].pos.y, "{size}");
                    }
                }
            });
        }
    }
}
