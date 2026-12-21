//! The wingsuit overlay: a theme engine that blends with the desktop's own
//! palette, and a renderer that turns an OverlayView into pixels.
//!
//! Design notes, with the reason for each decision:
//!
//! * **Palette from the desktop theme.** The overlay sits on top of the
//!   operator's work and must read as part of the system they trust. Colours
//!   come from the window, text, muted and accent roles of the active theme.
//! * **One accent, one meaning.** The theme accent is used only for elements
//!   that need a decision: the card title and the Approve button. Everything
//!   else is neutral, so colour alone never carries state.
//! * **Contrast is guaranteed, not hoped for.** Text colours are adjusted until
//!   they reach 4.5:1 against the surface as composited over both a black and a
//!   white backdrop, and the surface opacity rises when that is not enough.
//! * **Type is the desktop's UI font** at 15 px, 13 px for secondary text and
//!   18 px for card titles, because the operator reads it at a glance.
//! * **No motion, no icons, no shadows.** The overlay must not compete with the
//!   agent's own cursor for attention; text labels and distinct indicator
//!   shapes carry meaning.

#![forbid(unsafe_code)]

pub mod render;
pub mod theme;

pub use render::{Hit, Layout, Renderer};
pub use theme::{Theme, contrast, luminance, readable};

/// A straight-alpha RGBA8 image, ready for a wl_shm buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn is_blank(&self) -> bool {
        self.data.as_chunks::<4>().0.iter().all(|px| px[3] == 0)
    }

    /// Bytes in wl_shm ARGB8888 order on little-endian hosts: B, G, R, A.
    pub fn to_argb8888(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.data.len());
        for px in self.data.as_chunks::<4>().0 {
            out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        out
    }

    pub fn encode_png(&self) -> Result<Vec<u8>, String> {
        let rgba = image::RgbaImage::from_raw(self.width, self.height, self.data.clone())
            .ok_or("size mismatch")?;
        let mut out = Vec::new();
        let enc = image::codecs::png::PngEncoder::new(&mut out);
        image::ImageEncoder::write_image(
            enc,
            rgba.as_raw(),
            self.width,
            self.height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
        Ok(out)
    }
}
