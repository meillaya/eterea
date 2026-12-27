//! Daylight palette and type styles.
//!
//! The chrome styles are fixed. The text-size setting scales post and detail
//! body copy only, so the scaled helpers are used at those call sites and the
//! plain `serif`/`ui`/`mono` styles stay in chrome points.

use rune::color;
use rune::{Color, Family, TextStyle};

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color,
    pub ink: Color,
    pub muted: Color,
    pub line: Color,
    pub accent: Color,
    /// Quiet lavender used by the media-repair progress fill.
    pub progress: Color,
    pub quote_rule: Color,
    pub band: Color,
    #[allow(dead_code)]
    pub scrim: Color,
}

pub fn light() -> Palette {
    Palette {
        bg: color::hex("#f7f6f3").unwrap(),
        ink: color::hex("#1a1a18").unwrap(),
        muted: color::hex("#6c6b64").unwrap(),
        line: color::hex("#dedcd6").unwrap(),
        accent: color::hex("#2447b8").unwrap(),
        progress: color::hex("#b3a4e8").unwrap(),
        quote_rule: color::hex("#c9c6bf").unwrap(),
        band: color::hex("#efeee9").unwrap(),
        scrim: color::hex("#0d0d0c").unwrap().alpha(0.86),
    }
}

#[allow(dead_code)]
pub fn night() -> Palette {
    Palette {
        bg: color::hex("#141412").unwrap(),
        ink: color::hex("#ecebe4").unwrap(),
        muted: color::hex("#98958b").unwrap(),
        line: color::hex("#2a2a25").unwrap(),
        accent: color::hex("#8fa8ff").unwrap(),
        progress: color::hex("#c9bcff").unwrap(),
        quote_rule: color::hex("#3a3a33").unwrap(),
        band: color::hex("#1c1d19").unwrap(),
        scrim: color::hex("#050505").unwrap().alpha(0.9),
    }
}

pub fn serif(size: f32) -> TextStyle {
    TextStyle::new(size, 400.0).family(Family::Named("Newsreader"))
}

pub fn ui(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).family(Family::Named("Instrument Sans"))
}

pub fn mono(size: f32) -> TextStyle {
    TextStyle::new(size, 400.0).family(Family::Named("IBM Plex Mono"))
}

/// A post/detail body size multiplied by the reader's text-size factor.
pub fn scaled_size(size: f32, factor: f32) -> f32 {
    size * factor
}

/// Newsreader at the reader's text-size factor (post and detail body copy).
pub fn serif_scaled(size: f32, factor: f32) -> TextStyle {
    serif(scaled_size(size, factor))
}

/// Instrument Sans at the reader's text-size factor (quote and note copy).
pub fn ui_scaled(size: f32, weight: f32, factor: f32) -> TextStyle {
    ui(scaled_size(size, factor), weight)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color, b: Color) -> f32 {
        let (light, dark) = (
            a.luminance().max(b.luminance()),
            a.luminance().min(b.luminance()),
        );
        (light + 0.05) / (dark + 0.05)
    }

    #[test]
    fn muted_text_clears_the_contrast_gate() {
        for palette in [light(), night()] {
            let ratio = contrast(palette.muted, palette.bg);
            assert!(ratio >= 4.5, "muted/bg contrast {ratio:.2} is below 4.5");
            let ink_ratio = contrast(palette.ink, palette.bg);
            assert!(
                ink_ratio >= 7.0,
                "ink/bg contrast {ink_ratio:.2} is below 7"
            );
        }
    }

    #[test]
    fn band_text_clears_the_contrast_gate() {
        // `band` carries muted placeholders and hovered author rows (name is
        // ink, handle and count are muted), so both pairs must clear the gate.
        for palette in [light(), night()] {
            let muted_ratio = contrast(palette.muted, palette.band);
            assert!(
                muted_ratio >= 4.5,
                "muted/band contrast {muted_ratio:.2} is below 4.5"
            );
            let ink_ratio = contrast(palette.ink, palette.band);
            assert!(
                ink_ratio >= 7.0,
                "ink/band contrast {ink_ratio:.2} is below 7"
            );
            let accent_ratio = contrast(palette.accent, palette.band);
            assert!(
                accent_ratio >= 4.5,
                "accent/band contrast {accent_ratio:.2} is below 4.5"
            );
        }
    }

    #[test]
    fn chrome_styles_stay_at_their_point_sizes() {
        assert_eq!(serif(20.0).size, 20.0);
        assert_eq!(ui(12.5, 400.0).size, 12.5);
        assert_eq!(mono(10.5).size, 10.5);
    }

    #[test]
    fn body_styles_scale_by_the_reader_factor() {
        assert_eq!(scaled_size(21.0, 1.0), 21.0);
        assert_eq!(scaled_size(21.0, 1.12), 23.52);
        assert_eq!(scaled_size(22.0, 1.25), 27.5);
        assert_eq!(serif_scaled(21.0, 1.25).size, 26.25);
        assert_eq!(ui_scaled(14.0, 400.0, 1.25).size, 17.5);
    }
}
