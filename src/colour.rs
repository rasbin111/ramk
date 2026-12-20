//! Colour helpers: keep text readable on whatever background a theme uses.
use eframe::egui::Color32;

fn channel(value: u8) -> f32 {
    let v = value as f32 / 255.0;
    if v <= 0.03928 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// How bright a colour looks, from 0 (black) to 1 (white).
pub fn luminance(c: Color32) -> f32 {
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// The WCAG contrast ratio: 1 is invisible, 21 is black on white. 4.5 reads well.
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (x, y) = (luminance(a) + 0.05, luminance(b) + 0.05);
    x.max(y) / x.min(y)
}

pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

/// `colour`, made brighter on a dark background (or darker on a light one) if it
/// would be too hard to read there. Colours that already read well are untouched.
pub fn ensure_visible(colour: Color32, background: Color32, min: f32) -> Color32 {
    if contrast(colour, background) >= min {
        return colour;
    }
    let target = if luminance(background) < 0.5 { Color32::WHITE } else { Color32::BLACK };
    (1..=20)
        .map(|step| mix(colour, target, step as f32 / 20.0))
        .find(|c| contrast(*c, background) >= min)
        .unwrap_or(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dim_colours_are_lifted_and_good_ones_kept() {
        let nord_bg = Color32::from_rgb(0x2e, 0x34, 0x40);
        let comment = Color32::from_rgb(0x61, 0x6e, 0x88);
        assert!(contrast(comment, nord_bg) < 3.0);
        let fixed = ensure_visible(comment, nord_bg, 4.0);
        assert!(contrast(fixed, nord_bg) >= 4.0);
        let green = Color32::from_rgb(0xa3, 0xbe, 0x8c);
        assert_eq!(ensure_visible(green, nord_bg, 4.0), green);
        // The same text on a light background goes darker, not lighter.
        let paper = Color32::from_rgb(0xff, 0xff, 0xf8);
        let pale = Color32::from_rgb(0xcc, 0xcc, 0xcc);
        let dark = ensure_visible(pale, paper, 4.0);
        assert!(contrast(dark, paper) >= 4.0 && luminance(dark) < luminance(pale));
        // Black on black ends up readable too.
        assert!(contrast(ensure_visible(Color32::BLACK, Color32::BLACK, 4.0), Color32::BLACK) >= 4.0);
    }
}
