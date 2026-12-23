//! Colour math and the palette blender.

use wingsuit_core::ui::{OverlayPrefs, Palette, ThemeChoice};

pub type Rgb = [u8; 3];

/// WCAG relative luminance.
pub fn luminance(c: Rgb) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = v as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c[0]) + 0.7152 * channel(c[1]) + 0.0722 * channel(c[2])
}

/// WCAG contrast ratio, from 1.0 (identical) to 21.0 (black on white).
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Linear interpolation from 'a' to 'b' by 't' in 0..1.
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    let mut out = [0u8; 3];
    for i in 0..3 {
        out[i] = (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
    }
    out
}

/// 'src' at 'alpha' over an opaque 'backdrop'.
pub fn composite(src: Rgb, alpha: f32, backdrop: Rgb) -> Rgb {
    mix(backdrop, src, alpha)
}

fn min_contrast(text: Rgb, backgrounds: &[Rgb]) -> f32 {
    backgrounds
        .iter()
        .map(|bg| contrast(text, *bg))
        .fold(f32::INFINITY, f32::min)
}

/// The colour, or the closest adjustment of it, that reaches 'min' contrast
/// against every background. Adjustment goes toward white or black, whichever
/// the backgrounds call for, in ten steps.
pub fn readable(text: Rgb, backgrounds: &[Rgb], min: f32) -> Rgb {
    if min_contrast(text, backgrounds) >= min {
        return text;
    }
    let avg =
        backgrounds.iter().map(|c| luminance(*c)).sum::<f32>() / backgrounds.len().max(1) as f32;
    let target: Rgb = if avg < 0.35 {
        [255, 255, 255]
    } else {
        [0, 0, 0]
    };
    let mut best = target;
    let mut best_min = min_contrast(target, backgrounds);
    for step in 1..=10 {
        let candidate = mix(text, target, step as f32 / 10.0);
        let achieved = min_contrast(candidate, backgrounds);
        if achieved >= min {
            return candidate;
        }
        if achieved > best_min {
            best = candidate;
            best_min = achieved;
        }
    }
    best
}

/// Colours the renderer uses, derived from the desktop palette.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// Surface opacity actually used (may be higher than requested).
    pub opacity: f32,
    pub surface: Rgb,
    pub text: Rgb,
    pub muted: Rgb,
    pub border: Rgb,
    /// Used where the agent is at work and where the operator must decide.
    pub accent: Rgb,
    pub on_accent: Rgb,
    /// A quiet control on the surface: Pause, Deny.
    pub control: Rgb,
    pub control_border: Rgb,
    /// Stop, the one red control.
    pub stop: Rgb,
    pub stop_fill: Rgb,
    /// Horizon amber: the agent needs the operator.
    pub horizon: Rgb,
    /// Annotation strokes: fixed neutrals so they read over any content.
    pub mark: Rgb,
    pub mark_shadow: Rgb,
}

impl Default for Theme {
    fn default() -> Self {
        Self::blend(&Palette::default(), &OverlayPrefs::default())
    }
}

impl Theme {
    /// Builds the theme from the desktop palette and the user's overlay preferences.
    pub fn blend(p: &Palette, prefs: &OverlayPrefs) -> Theme {
        let dark = match prefs.theme {
            ThemeChoice::Auto => p.dark,
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
        };
        let mut opacity = prefs.opacity.clamp(0.5, 1.0);
        // Raise opacity until the theme's own text colour is readable over any backdrop.
        loop {
            let over = backdrops(p.window, opacity);
            if contrast(p.text, over[0]) >= 4.5
                && contrast(p.text, over[1]) >= 4.5
                && contrast(p.muted, over[0]) >= 4.5
                && contrast(p.muted, over[1]) >= 4.5
            {
                break;
            }
            if opacity >= 1.0 {
                break;
            }
            opacity = (opacity + 0.04).min(1.0);
        }
        let over = backdrops(p.window, opacity);
        let text = readable(p.text, &over, 4.5);
        let muted = readable(p.muted, &over, 4.5);
        let accent = readable(p.accent, &over, 4.5);
        let on_accent = readable(p.on_accent, &[p.accent], 4.5);
        // The surface is a raised card; controls and their edges are it, a step lighter.
        let toward = if dark { text } else { [0, 0, 0] };
        let border = mix(p.window, toward, 0.14);
        let control = mix(p.window, toward, 0.095);
        let control_border = mix(p.window, toward, 0.16);
        let stop = readable(
            if dark { [236, 104, 104] } else { [168, 24, 24] },
            &over,
            4.5,
        );
        let stop_fill = mix(p.window, stop, 0.16);
        let horizon = readable(if dark { [227, 170, 91] } else { [138, 82, 6] }, &over, 4.5);
        Theme {
            dark,
            opacity,
            surface: p.window,
            text,
            muted,
            border,
            control,
            control_border,
            stop,
            stop_fill,
            horizon,
            accent,
            on_accent,
            mark: [255, 255, 255],
            mark_shadow: [0, 0, 0],
        }
    }
}

/// The surface composited over the two extreme backdrops.
fn backdrops(surface: Rgb, opacity: f32) -> [Rgb; 2] {
    [
        composite(surface, opacity, [0, 0, 0]),
        composite(surface, opacity, [255, 255, 255]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catppuccin() -> Palette {
        Palette {
            dark: true,
            window: [41, 44, 60],
            text: [198, 208, 245],
            muted: [165, 173, 206],
            accent: [140, 170, 238],
            on_accent: [17, 17, 27],
            border: [98, 104, 128],
        }
    }

    fn breeze_light() -> Palette {
        Palette {
            dark: false,
            window: [252, 252, 252],
            text: [35, 38, 39],
            muted: [100, 104, 108],
            accent: [50, 160, 230],
            on_accent: [255, 255, 255],
            border: [214, 214, 214],
        }
    }

    fn worst(theme: &Theme, fg: Rgb) -> f32 {
        let over = backdrops(theme.surface, theme.opacity);
        contrast(fg, over[0]).min(contrast(fg, over[1]))
    }

    #[test]
    fn contrast_math_matches_wcag() {
        assert!((contrast([0, 0, 0], [255, 255, 255]) - 21.0).abs() < 0.01);
        assert!((contrast([255, 255, 255], [255, 255, 255]) - 1.0).abs() < 0.01);
        assert!((contrast([30, 30, 30], [240, 240, 240]) - 14.6).abs() < 0.3);
    }

    #[test]
    fn dark_theme_text_is_readable_over_any_backdrop() {
        let theme = Theme::blend(&catppuccin(), &OverlayPrefs::default());
        assert!(worst(&theme, theme.text) >= 4.5);
        assert!(worst(&theme, theme.muted) >= 4.5);
        assert!(worst(&theme, theme.accent) >= 4.5);
        assert!(contrast(theme.on_accent, [140, 170, 238]) >= 4.5);
        assert_eq!(
            theme.text,
            [198, 208, 245],
            "the theme's own text colour is kept when it already passes"
        );
    }

    #[test]
    fn light_theme_text_is_readable_too() {
        // The palette follows the desktop, as it does unless the user fixes the theme.
        let prefs = OverlayPrefs {
            theme: ThemeChoice::Auto,
            ..OverlayPrefs::default()
        };
        let theme = Theme::blend(&breeze_light(), &prefs);
        assert!(!theme.dark);
        assert!(worst(&theme, theme.text) >= 4.5);
        assert!(worst(&theme, theme.muted) >= 4.5, "{:?}", theme.muted);
        assert!(
            worst(&theme, theme.accent) >= 4.5,
            "accent is darkened for use as text"
        );
    }

    #[test]
    fn low_contrast_palettes_get_fixed_not_shipped() {
        // Grey on grey: the palette itself is unusable.
        let bad = Palette {
            dark: true,
            window: [90, 90, 90],
            text: [110, 110, 110],
            muted: [100, 100, 100],
            accent: [95, 95, 95],
            on_accent: [105, 105, 105],
            border: [92, 92, 92],
        };
        let theme = Theme::blend(
            &bad,
            &OverlayPrefs {
                opacity: 0.9,
                ..OverlayPrefs::default()
            },
        );
        assert!(worst(&theme, theme.text) >= 4.5);
        assert!(worst(&theme, theme.muted) >= 4.5);
    }

    #[test]
    fn explicit_theme_choice_overrides_detection() {
        let prefs = OverlayPrefs {
            theme: ThemeChoice::Light,
            ..OverlayPrefs::default()
        };
        assert!(!Theme::blend(&catppuccin(), &prefs).dark);
        let prefs = OverlayPrefs {
            theme: ThemeChoice::Dark,
            ..OverlayPrefs::default()
        };
        assert!(Theme::blend(&breeze_light(), &prefs).dark);
    }
}
