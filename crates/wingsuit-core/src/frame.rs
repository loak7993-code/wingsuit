//! Frames, geometry and window identity, shared by the core and every platform.

use std::fmt;
use std::io::Cursor;
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};

/// A point in image or screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }

    pub fn distance_to(&self, other: Point) -> f32 {
        let dx = (self.x - other.x) as f32;
        let dy = (self.y - other.y) as f32;
        (dx * dx + dy * dy).sqrt()
    }
}

/// An axis-aligned rectangle in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn center(&self) -> Point {
        Point::new(self.x + self.w / 2, self.y + self.h / 2)
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.y >= self.y && p.x < self.right() && p.y < self.bottom()
    }

    pub fn clamped_point(&self, p: Point) -> Point {
        Point::new(
            p.x.clamp(self.x, self.right().saturating_sub(1)),
            p.y.clamp(self.y, self.bottom().saturating_sub(1)),
        )
    }

    pub fn intersection(&self, other: &Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }

    /// The parts of this rect that `other` does not cover: what stays visible
    /// of a window when another one lies over it. At most four rects.
    pub fn minus(&self, other: &Rect) -> Vec<Rect> {
        let over = self.intersection(other);
        if over.is_empty() {
            return vec![*self];
        }
        let mut parts = Vec::with_capacity(4);
        if over.y > self.y {
            parts.push(Rect::new(self.x, self.y, self.w, over.y - self.y));
        }
        if over.bottom() < self.bottom() {
            parts.push(Rect::new(
                self.x,
                over.bottom(),
                self.w,
                self.bottom() - over.bottom(),
            ));
        }
        if over.x > self.x {
            parts.push(Rect::new(self.x, over.y, over.x - self.x, over.h));
        }
        if over.right() < self.right() {
            parts.push(Rect::new(
                over.right(),
                over.y,
                self.right() - over.right(),
                over.h,
            ));
        }
        parts
    }

    pub fn scaled(&self, factor: f64) -> Rect {
        let f = |v: i64| (v as f64 * factor).round() as i32;
        Rect::new(
            f(self.x as i64),
            f(self.y as i64),
            f(self.w as i64),
            f(self.h as i64),
        )
    }

    /// A square region of the given side centred on `p`.
    pub fn around(p: Point, side: i32) -> Rect {
        Rect::new(p.x - side / 2, p.y - side / 2, side, side)
    }
}

/// Identity of the window the agent is looking at, as far as the platform can tell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub app_id: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
    pub pid: Option<u32>,
    /// Geometry in the logical coordinates of the captured output, counted
    /// from its top-left corner, when the platform knows it.
    pub geometry: Option<Rect>,
}

impl WindowInfo {
    pub fn unknown() -> Self {
        Self::default()
    }

    pub fn is_known(&self) -> bool {
        self.app_id.is_some() || self.class.is_some() || self.title.is_some()
    }

    pub fn identities(&self) -> impl Iterator<Item = &str> {
        [&self.app_id, &self.class, &self.title]
            .into_iter()
            .filter_map(|s| s.as_deref())
    }

    pub fn label(&self) -> String {
        let name = self
            .app_id
            .as_deref()
            .or(self.class.as_deref())
            .unwrap_or("unknown app");
        match &self.title {
            Some(t) if !t.trim().is_empty() => format!("{name} \"{t}\""),
            _ => name.to_string(),
        }
    }
}

/// Maps coordinates in the image the model saw back to capture pixels.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct ViewGeom {
    /// Top-left of the model image inside the capture, in capture pixels.
    pub offset: Point,
    /// Capture pixels per model pixel.
    pub scale: f32,
}

impl ViewGeom {
    pub const IDENTITY: ViewGeom = ViewGeom {
        offset: Point::new(0, 0),
        scale: 1.0,
    };

    pub fn to_capture(&self, p: Point) -> Point {
        Point::new(
            self.offset.x + (p.x as f32 * self.scale).round() as i32,
            self.offset.y + (p.y as f32 * self.scale).round() as i32,
        )
    }
}

#[derive(Debug, thiserror::Error)]
#[error("frame buffer holds {found} bytes, expected {expected} for {width}x{height} RGBA")]
pub struct FrameSizeError {
    pub width: u32,
    pub height: u32,
    pub expected: usize,
    pub found: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Jpeg,
    Png,
}

/// One captured frame: 8-bit RGBA, row-major, top-down.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes.
    pub data: Arc<Vec<u8>>,
    /// Monotonic sequence number from the capture source.
    pub seq: u64,
    pub captured: Instant,
    /// Regions blanked before the frame could leave the machine.
    pub masks: Vec<Rect>,
}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Frame")
            .field("size", &(self.width, self.height))
            .field("seq", &self.seq)
            .field("masks", &self.masks)
            .finish()
    }
}

impl Frame {
    pub fn new(width: u32, height: u32, data: Vec<u8>, seq: u64) -> Result<Self, FrameSizeError> {
        let expected = width as usize * height as usize * 4;
        if data.len() != expected {
            return Err(FrameSizeError {
                width,
                height,
                expected,
                found: data.len(),
            });
        }
        Ok(Self {
            width,
            height,
            data: Arc::new(data),
            seq,
            captured: Instant::now(),
            masks: Vec::new(),
        })
    }

    pub fn blank(width: u32, height: u32, rgb: [u8; 3], seq: u64) -> Self {
        let mut data = vec![0u8; width as usize * height as usize * 4];
        for px in data.as_chunks_mut::<4>().0 {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
            px[3] = 255;
        }
        Self {
            width,
            height,
            data: Arc::new(data),
            seq,
            captured: Instant::now(),
            masks: Vec::new(),
        }
    }

    /// Builds a frame from a packed BGRx or BGRA buffer with the given row stride.
    pub fn from_bgra(
        width: u32,
        height: u32,
        src: &[u8],
        stride: usize,
        seq: u64,
    ) -> Result<Self, FrameSizeError> {
        let mut out = vec![0u8; width as usize * height as usize * 4];
        copy_strided(width, height, src, stride, &mut out, |px| {
            [px[2], px[1], px[0], 255]
        });
        Frame::new(width, height, out, seq)
    }

    /// Builds a frame from a packed RGBA or BGRx buffer. `order` names the byte order.
    pub fn from_packed(
        width: u32,
        height: u32,
        src: &[u8],
        stride: usize,
        order: PackOrder,
        seq: u64,
    ) -> Result<Self, FrameSizeError> {
        // A buffer too short for its rows would be read past its end.
        let row = if stride == 0 {
            width as usize * 4
        } else {
            stride
        };
        let needed = row * (height as usize).saturating_sub(1) + width as usize * 4;
        if row < width as usize * 4 || src.len() < needed {
            return Err(FrameSizeError {
                width,
                height,
                expected: needed,
                found: src.len(),
            });
        }
        let mut out = vec![0u8; width as usize * height as usize * 4];
        match order {
            PackOrder::Rgba => copy_strided(width, height, src, stride, &mut out, |px| {
                [px[0], px[1], px[2], px[3]]
            }),
            PackOrder::Bgra => copy_strided(width, height, src, stride, &mut out, |px| {
                [px[2], px[1], px[0], px[3]]
            }),
            PackOrder::Bgrx => copy_strided(width, height, src, stride, &mut out, |px| {
                [px[2], px[1], px[0], 255]
            }),
            PackOrder::Rgbx => copy_strided(width, height, src, stride, &mut out, |px| {
                [px[0], px[1], px[2], 255]
            }),
        }
        Frame::new(width, height, out, seq)
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        if x < 0 || y < 0 || x as u32 >= self.width || y as u32 >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Some([self.data[i], self.data[i + 1], self.data[i + 2]])
    }

    pub fn fill(&mut self, r: Rect, rgb: [u8; 3]) {
        let r = r.intersection(&Rect::new(0, 0, self.width as i32, self.height as i32));
        if r.is_empty() {
            return;
        }
        let w = self.width as usize;
        let data = Arc::make_mut(&mut self.data);
        for y in r.y..r.bottom() {
            let row = y as usize * w;
            for x in r.x..r.right() {
                let i = (row + x as usize) * 4;
                data[i] = rgb[0];
                data[i + 1] = rgb[1];
                data[i + 2] = rgb[2];
            }
        }
        self.masks.push(r);
    }

    /// The part of the frame inside `r`. A rect that lies outside the frame
    /// yields the whole frame rather than a panic or a stray row.
    pub fn crop(&self, r: Rect) -> Frame {
        let r = r.intersection(&Rect::new(0, 0, self.width as i32, self.height as i32));
        if r.is_empty() {
            return self.clone();
        }
        let (w, h) = (r.w as u32, r.h as u32);
        let mut out = vec![0u8; w as usize * h as usize * 4];
        let sw = self.width as usize;
        for y in 0..h as usize {
            let src = ((r.y as usize + y) * sw + r.x as usize) * 4;
            let dst = y * w as usize * 4;
            out[dst..dst + w as usize * 4].copy_from_slice(&self.data[src..src + w as usize * 4]);
        }
        Frame {
            width: w,
            height: h,
            data: Arc::new(out),
            seq: self.seq,
            captured: self.captured,
            masks: self
                .masks
                .iter()
                .map(|m| Rect::new(m.x - r.x, m.y - r.y, m.w, m.h))
                .collect(),
        }
    }

    /// Shrinks the frame so it fits inside `max_w` x `max_h`, keeping the aspect ratio.
    pub fn resize_max(&self, max_w: u32, max_h: u32) -> Frame {
        if self.width <= max_w && self.height <= max_h {
            return self.clone();
        }
        let ratio = (max_w as f64 / self.width as f64).min(max_h as f64 / self.height as f64);
        let nw = ((self.width as f64 * ratio).floor() as u32).max(1);
        let nh = ((self.height as f64 * ratio).floor() as u32).max(1);
        let src = match image::RgbaImage::from_raw(self.width, self.height, self.data.to_vec()) {
            Some(img) => img,
            None => return self.clone(),
        };
        let down = self.width as f64 / nw as f64;
        let out = if down >= 3.0 {
            image::imageops::thumbnail(&src, nw, nh)
        } else {
            image::imageops::resize(&src, nw, nh, image::imageops::FilterType::Triangle)
        };
        let data = Arc::new(out.into_raw());
        Frame {
            width: nw,
            height: nh,
            data,
            seq: self.seq,
            captured: self.captured,
            masks: self.masks.iter().map(|m| m.scaled(ratio)).collect(),
        }
    }

    /// Fraction of sampled pixels in `r` that differ between this frame and `other`.
    pub fn diff_ratio(&self, other: &Frame, r: Rect, tolerance: u8) -> f32 {
        if self.width != other.width || self.height != other.height {
            return 1.0;
        }
        let r = r.intersection(&Rect::new(0, 0, self.width as i32, self.height as i32));
        if r.is_empty() {
            return 0.0;
        }
        let step = if r.w * r.h > 40_000 { 2 } else { 1 };
        let w = self.width as usize;
        let (mut seen, mut changed) = (0u32, 0u32);
        let mut y = r.y;
        while y < r.bottom() {
            let mut x = r.x;
            while x < r.right() {
                let i = (y as usize * w + x as usize) * 4;
                let a = &self.data[i..i + 3];
                let b = &other.data[i..i + 3];
                seen += 1;
                if (a[0] as i16 - b[0] as i16).unsigned_abs() > tolerance as u16
                    || (a[1] as i16 - b[1] as i16).unsigned_abs() > tolerance as u16
                    || (a[2] as i16 - b[2] as i16).unsigned_abs() > tolerance as u16
                {
                    changed += 1;
                }
                x += step;
            }
            y += step;
        }
        if seen == 0 {
            0.0
        } else {
            changed as f32 / seen as f32
        }
    }

    /// A cheap signature of the pixels in `r`, used to notice that a click target changed.
    pub fn region_signature(&self, r: Rect, step: usize) -> u64 {
        let r = r.intersection(&Rect::new(0, 0, self.width as i32, self.height as i32));
        let mut h: u64 = 0xcbf29ce484222325;
        let w = self.width as usize;
        let step = step.max(1) as i32;
        let mut y = r.y;
        while y < r.bottom() {
            let mut x = r.x;
            while x < r.right() {
                if x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height {
                    let i = (y as usize * w + x as usize) * 4;
                    for &b in &self.data[i..i + 3] {
                        h ^= b as u64;
                        h = h.wrapping_mul(0x100000001b3);
                    }
                }
                x += step;
            }
            y += step;
        }
        h
    }

    /// Encodes the frame as JPEG or PNG.
    pub fn encode(&self, format: ImageFormat, quality: u8) -> Result<Vec<u8>, String> {
        let rgba = image::RgbaImage::from_raw(self.width, self.height, self.data.to_vec())
            .ok_or("frame buffer size mismatch")?;
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        let mut out = Vec::new();
        let result = match format {
            ImageFormat::Jpeg => {
                let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(
                    Cursor::new(&mut out),
                    quality.clamp(1, 100),
                );
                rgb.write_with_encoder(enc)
            }
            ImageFormat::Png => {
                use image::ImageEncoder;
                let enc = image::codecs::png::PngEncoder::new_with_quality(
                    Cursor::new(&mut out),
                    image::codecs::png::CompressionType::Fast,
                    image::codecs::png::FilterType::Adaptive,
                );
                enc.write_image(
                    rgb.as_raw(),
                    self.width,
                    self.height,
                    image::ExtendedColorType::Rgb8,
                )
            }
        };
        result.map_err(|e| format!("could not encode frame: {e}"))?;
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackOrder {
    Rgba,
    Bgra,
    Bgrx,
    Rgbx,
}

fn copy_strided(
    width: u32,
    height: u32,
    src: &[u8],
    stride: usize,
    out: &mut [u8],
    map: impl Fn(&[u8]) -> [u8; 4],
) {
    let w = width as usize;
    let src_stride = if stride == 0 { w * 4 } else { stride };
    for y in 0..height as usize {
        let row = y * src_stride;
        let dst = y * w * 4;
        for x in 0..w {
            let s = row + x * 4;
            let px = map(&src[s..s + 4]);
            let d = dst + x * 4;
            out[d..d + 4].copy_from_slice(&px);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(w: u32, h: u32) -> Frame {
        Frame::new(w, h, vec![7; (w * h * 4) as usize], 1).unwrap()
    }

    #[test]
    fn a_rect_outside_the_frame_leaves_it_whole() {
        let frame = rgba(8, 6);
        for stray in [
            Rect::new(100, 100, 4, 4),
            Rect::new(-50, 2, 4, 4),
            Rect::new(2, -50, 4, 4),
            Rect::new(2, 2, 0, 0),
        ] {
            let out = frame.crop(stray);
            assert_eq!((out.width, out.height), (8, 6), "{stray:?}");
        }
        let out = frame.crop(Rect::new(2, 1, 20, 3));
        assert_eq!((out.width, out.height), (6, 3));
    }

    #[test]
    fn short_or_narrow_buffers_are_refused_not_read() {
        assert!(Frame::from_packed(4, 4, &[0; 63], 16, PackOrder::Rgba, 1).is_err());
        assert!(Frame::from_packed(4, 4, &[0; 64], 12, PackOrder::Rgba, 1).is_err());
        let ok = Frame::from_packed(4, 4, &[0; 64], 16, PackOrder::Rgba, 1).unwrap();
        assert_eq!((ok.width, ok.height), (4, 4));
    }

    #[test]
    fn minus_keeps_what_the_other_rect_does_not_cover() {
        let window = Rect::new(0, 0, 10, 10);
        assert_eq!(window.minus(&Rect::new(20, 20, 5, 5)), vec![window]);
        assert_eq!(window.minus(&window), Vec::<Rect>::new());
        let parts = window.minus(&Rect::new(3, 3, 4, 4));
        let area: i32 = parts.iter().map(|r| r.w * r.h).sum();
        assert_eq!(area, 100 - 16);
        assert_eq!(parts.len(), 4);
        assert_eq!(window.minus(&Rect::new(5, 5, 10, 10)).len(), 2);
    }
}
