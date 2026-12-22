//! Reads the desktop's palette so the overlay blends in: KDE's kdeglobals
//! first, then GTK's dark preference, then a neutral default.

use std::path::PathBuf;

use wingsuit_core::ui::{OverlayPrefs, Palette};

fn rgb(value: &str) -> Option<[u8; 3]> {
    let parts: Vec<u8> = value
        .split(',')
        .filter_map(|p| p.trim().parse::<u8>().ok())
        .collect();
    let [r, g, b]: [u8; 3] = parts.try_into().ok()?;
    Some([r, g, b])
}

fn section<'a>(text: &'a str, name: &str) -> impl Iterator<Item = (&'a str, &'a str)> {
    let mut current = "";
    text.lines().filter_map(move |line| {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            current = &line[1..line.len() - 1];
            return None;
        }
        if current != name {
            return None;
        }
        line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
    })
}

fn value<'a>(text: &'a str, name: &str, key: &str) -> Option<&'a str> {
    section(text, name).find(|(k, _)| *k == key).map(|(_, v)| v)
}

/// Builds the palette from a kdeglobals file's content.
pub fn from_kdeglobals(text: &str) -> Option<Palette> {
    let window = value(text, "Colors:Window", "BackgroundNormal")
        .and_then(rgb)
        .or_else(|| value(text, "Colors:View", "BackgroundNormal").and_then(rgb))?;
    let text_color = value(text, "Colors:Window", "ForegroundNormal")
        .and_then(rgb)
        .or_else(|| value(text, "Colors:View", "ForegroundNormal").and_then(rgb))?;
    let muted = value(text, "Colors:Window", "ForegroundInactive")
        .and_then(rgb)
        .unwrap_or(text_color);
    let accent = value(text, "General", "AccentColor")
        .and_then(rgb)
        .or_else(|| value(text, "Colors:Selection", "BackgroundNormal").and_then(rgb))
        .unwrap_or([61, 174, 233]);
    let on_accent = value(text, "Colors:Selection", "ForegroundNormal")
        .and_then(rgb)
        .unwrap_or([255, 255, 255]);
    let border = value(text, "Colors:Window", "BackgroundAlternate")
        .and_then(rgb)
        .unwrap_or(window);
    let dark = wingsuit_overlay::theme::luminance(window) < 0.5
        || value(text, "General", "ColorScheme").is_some_and(|s| {
            let s = s.to_ascii_lowercase();
            s.contains("dark") || s.starts_with("catppuccin")
        });
    Some(Palette {
        dark,
        window,
        text: text_color,
        muted,
        accent,
        on_accent,
        border,
    })
}

fn gtk_prefers_dark() -> Option<bool> {
    for file in ["gtk-3.0/settings.ini", "gtk-4.0/settings.ini"] {
        let path = dirs_config().join(file);
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some((_, v)) =
                section(&text, "Settings").find(|(k, _)| *k == "gtk-application-prefer-dark-theme")
        {
            return Some(v == "true");
        }
    }
    None
}

fn dirs_config() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".config"))
                .unwrap_or_default()
        })
}

/// The palette to use on this desktop.
pub fn detect() -> (Palette, &'static str) {
    let path = dirs_config().join("kdeglobals");
    if let Ok(text) = std::fs::read_to_string(&path)
        && let Some(p) = from_kdeglobals(&text)
    {
        return (p, "KDE");
    }
    match gtk_prefers_dark() {
        Some(true) => (Palette::default(), "GTK (dark)"),
        Some(false) => (
            Palette {
                dark: false,
                window: [252, 252, 252],
                text: [35, 38, 39],
                muted: [96, 100, 104],
                accent: [32, 116, 214],
                on_accent: [255, 255, 255],
                border: [214, 214, 214],
            },
            "GTK (light)",
        ),
        None => (Palette::default(), "default"),
    }
}

/// The palette the overlay uses, given the user's preferences: the detected
/// desktop palette, or Rune's midnight one, with the accent either from the
/// desktop or the fixed blue.
pub fn choose(prefs: &OverlayPrefs) -> (Palette, &'static str) {
    use wingsuit_core::ui::{AccentChoice, ThemeChoice};
    let (detected, source) = detect();
    let blue = prefs.accent == AccentChoice::Blue;
    let mut palette = match prefs.theme {
        ThemeChoice::Dark => Palette::midnight(),
        ThemeChoice::Auto | ThemeChoice::Light => detected,
    };
    if blue {
        palette.accent = wingsuit_core::ui::BLUE;
        palette.on_accent = [17, 17, 27];
    }
    let source = match (prefs.theme, blue) {
        (ThemeChoice::Dark, true) => "midnight",
        (ThemeChoice::Dark, false) => "midnight, desktop accent",
        (_, true) => match detected.dark {
            true => "desktop palette, blue accent",
            false => "desktop palette (light), blue accent",
        },
        (_, false) => source,
    };
    (palette, source)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAPPE: &str = "[Colors:Window]\nBackgroundAlternate=35, 38, 52\nBackgroundNormal=41, 44, 60\nForegroundActive=239, 159, 118\nForegroundInactive=165, 173, 206\nForegroundNormal=198, 208, 245\n\n[Colors:Selection]\nBackgroundNormal=140, 170, 238\nForegroundNormal=17, 17, 27\n\n[General]\nColorScheme=CatppuccinFrappeBlue\n";

    #[test]
    fn reads_kde_palette() {
        let p = from_kdeglobals(FRAPPE).unwrap();
        assert_eq!(p.window, [41, 44, 60]);
        assert_eq!(p.text, [198, 208, 245]);
        assert_eq!(p.accent, [140, 170, 238]);
        assert_eq!(p.on_accent, [17, 17, 27]);
        assert!(p.dark);
        assert!(from_kdeglobals("[General]\nColorScheme=BreezeLight\n").is_none());
    }

    #[test]
    fn accent_color_wins_over_selection() {
        let text = format!(
            "{FRAPPE}\n[WM]\nactiveFont=Noto Sans,10,-1,5,50,0,0,0,0,0\n[General]\nAccentColor=246, 194, 166\n"
        );
        let p = from_kdeglobals(&text).unwrap();
        assert_eq!(p.accent, [246, 194, 166]);
    }
}
