//! The look of wingsuit: the mark, three glyphs, and nothing else. Every colour the
//! windows use is decided in `views::Palette`, by measurement, so that logic lives there.

use std::sync::OnceLock;

use rune::{El, Icon, Pixels, el};

/// The mark from `assets/logo.png`: a pilot in a wingsuit diving at the horizon, on a sky
/// that runs from deep blue to amber. It is the whole palette's source.
const LOGO: &[u8] = include_bytes!("../../../assets/logo.png");

/// One size of the mark, cut once. `small` is for the rail and the bubble (up to 32 pt at
/// 2x), `large` for the empty state; shrinking a 256 px image to 22 pt on the GPU shimmers.
struct Marks {
    small: Pixels,
    large: Pixels,
}

fn marks() -> &'static Marks {
    static MARKS: OnceLock<Marks> = OnceLock::new();
    MARKS.get_or_init(|| {
        let cut = |side: u32| -> Pixels {
            let Ok(img) = image::load_from_memory(LOGO) else {
                return Pixels::new();
            };
            let resized = image::imageops::resize(
                &img.to_rgba8(),
                side,
                side,
                image::imageops::FilterType::Lanczos3,
            );
            let (w, h) = (resized.width(), resized.height());
            Pixels::from_rgba(w, h, resized.into_raw())
        };
        Marks {
            small: cut(64),
            large: cut(192),
        }
    })
}

/// The mark at `size` points, square.
pub fn mark(size: f32) -> El {
    let pixels = if size <= 32.0 {
        &marks().small
    } else {
        &marks().large
    };
    el().size(size, size).pixels(pixels)
}

// The glyphs are drawn here as plain shapes on a 16 pt grid, so the instrument panel
// carries no third-party icon-library look. Rune fills an icon with its `color`.
pub static PAUSE: Icon = Icon::svg(
    "wingsuit-pause",
    r#"<svg viewBox="0 0 16 16"><rect x="3.6" y="3" width="3.3" height="10" rx="1.2"/><rect x="9.1" y="3" width="3.3" height="10" rx="1.2"/></svg>"#,
);

pub static RESUME: Icon = Icon::svg(
    "wingsuit-resume",
    r#"<svg viewBox="0 0 16 16"><path d="M5.2 3.1v9.8a.8.8 0 0 0 1.2.7l7.7-4.9a.8.8 0 0 0 0-1.4L6.4 2.4a.8.8 0 0 0-1.2.7z"/></svg>"#,
);

pub static STOP: Icon = Icon::svg(
    "wingsuit-stop",
    r#"<svg viewBox="0 0 16 16"><rect x="3.6" y="3.6" width="8.8" height="8.8" rx="2"/></svg>"#,
);

pub static SEND: Icon = Icon::svg(
    "wingsuit-send",
    r#"<svg viewBox="0 0 16 16"><path d="M8 1.9a.8.8 0 0 1 .57.24l4.8 4.8a.8.8 0 1 1-1.14 1.13L8.8 4.64V13a.8.8 0 0 1-1.6 0V4.64L3.77 8.07A.8.8 0 1 1 2.63 6.94l4.8-4.8A.8.8 0 0 1 8 1.9z"/></svg>"#,
);

pub static UNPLUGGED: Icon = Icon::svg(
    "wingsuit-unplugged",
    r#"<svg viewBox="0 0 16 16"><path d="M5.3 1.8a.7.7 0 0 1 .7.7V5h4V2.5a.7.7 0 0 1 1.4 0V5h.3A1.3 1.3 0 0 1 13 6.3v1.2a5 5 0 0 1-4.3 4.95V14a.7.7 0 0 1-1.4 0v-1.55A5 5 0 0 1 3 7.5V6.3A1.3 1.3 0 0 1 4.3 5h.3V2.5a.7.7 0 0 1 .7-.7z"/></svg>"#,
);
