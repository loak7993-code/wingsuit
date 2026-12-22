//! Renders the status bar for the README, in the midnight theme with the
//! agent's latest words under it:
//! `cargo run -p wingsuit-overlay --example readme_bar -- docs/images/status-bar.png`

use std::path::Path;

use wingsuit_core::ui::{OverlayPrefs, OverlayView, State};
use wingsuit_overlay::{Renderer, Theme};

fn main() {
    let out = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "status-bar.png".into());
    // This size puts the bar at 722 pixels wide, the width the README shows it at.
    let (width, height) = (1444, 812);
    let mut renderer = Renderer::new(Theme::default(), &OverlayPrefs::default());
    let mut view = OverlayView::status(State::Acting, "Opening the reply box", None);
    view.bubble =
        Some("Opening the reply box, then typing the answer and attaching the numbers.".into());
    let frame = renderer.render(&view, width, height, None);
    let bar = renderer
        .layout(&view, width, height)
        .bar
        .expect("the bar is visible");
    let (x0, y0) = (bar.x - 1, bar.y - 1);
    let (x1, y1) = (bar.right() + 1, bar.bottom() + 1);
    let (cw, ch) = ((x1 - x0) as u32, (y1 - y0) as u32);
    // Over black, so the corners of the panel show and the PNG has no alpha channel.
    let mut rgb = vec![0u8; (cw * ch * 3) as usize];
    for y in 0..ch {
        for x in 0..cw {
            let i = (((y0 as u32 + y) * width + x0 as u32 + x) * 4) as usize;
            let a = frame.data[i + 3] as u32;
            let o = ((y * cw + x) * 3) as usize;
            for k in 0..3 {
                rgb[o + k] = (frame.data[i + k] as u32 * a / 255) as u8;
            }
        }
    }
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(std::io::BufWriter::new(
            std::fs::File::create(Path::new(&out)).expect("create the output file"),
        )),
        &rgb,
        cw,
        ch,
        image::ExtendedColorType::Rgb8,
    )
    .expect("write the PNG");
    println!("wrote {out}: {cw}x{ch}");
}
