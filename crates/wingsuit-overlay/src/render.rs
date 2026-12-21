//! Turns an OverlayView into pixels: a status bar at the top, a decision card
//! in the middle when one is pending, and annotations drawn in place.

use std::cmp;

use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use tiny_skia::{FillRule, Paint, Path, PathBuilder, Pixmap, Rect as SkiaRect, Stroke, Transform};
use wingsuit_core::action::Shape;
use wingsuit_core::frame::{Point, Rect};
use wingsuit_core::ui::{ConfirmOption, OverlayPrefs, OverlayView, State, Tone};

use crate::RgbaImage;
use crate::theme::{Rgb, Theme};

/// What the pointer landed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Pause,
    Stop,
    Button(ConfirmOption),
}

/// Where everything was drawn, for hit testing and input regions.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub width: u32,
    pub height: u32,
    pub bar: Option<Rect>,
    pub card: Option<Rect>,
    pub buttons: Vec<(Rect, ConfirmOption)>,
    pub pause: Option<Rect>,
    pub stop: Option<Rect>,
    /// Whether anything at all is visible.
    pub visible: bool,
    lines: Option<CardLines>,
}

/// Text rows of the card, laid out once so drawing and measuring agree.
#[derive(Debug, Clone, PartialEq)]
struct CardLines {
    title_size: f32,
    size: f32,
    small: f32,
    body: Vec<String>,
    context: Vec<String>,
    why: Vec<String>,
}

/// Line height for a font size, matching the text shaper's metrics.
fn line_h(size: f32) -> f32 {
    size * 1.35
}

impl Layout {
    pub fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let p = Point::new(x, y);
        if let Some(r) = self.stop
            && r.contains(p)
        {
            return Some(Hit::Stop);
        }
        if let Some(r) = self.pause
            && r.contains(p)
        {
            return Some(Hit::Pause);
        }
        for (r, option) in &self.buttons {
            if r.contains(p) {
                return Some(Hit::Button(*option));
            }
        }
        None
    }

    /// Rectangles that take pointer input; everything else passes through to apps.
    pub fn input_regions(&self) -> Vec<Rect> {
        [self.bar, self.card].into_iter().flatten().collect()
    }
}

pub struct Renderer {
    fonts: FontSystem,
    swash: SwashCache,
    family: String,
    theme: Theme,
    base_size: f32,
}

const FALLBACK_FAMILIES: &[&str] = &[
    "Noto Sans",
    "DejaVu Sans",
    "Liberation Sans",
    "Cantarell",
    "Ubuntu",
    "Roboto",
    "Arial",
];

impl Renderer {
    pub fn new(theme: Theme, prefs: &OverlayPrefs) -> Self {
        let fonts = FontSystem::new();
        let family = if prefs.font.trim().is_empty() {
            FALLBACK_FAMILIES
                .iter()
                .map(|f| f.to_string())
                .find(|f| {
                    fonts
                        .db()
                        .faces()
                        .any(|face| face.families.iter().any(|(n, _)| n == f))
                })
                .unwrap_or_else(|| "Sans Serif".to_string())
        } else {
            prefs.font.trim().to_string()
        };
        Self {
            fonts,
            swash: SwashCache::new(),
            family,
            theme,
            base_size: prefs.font_size.clamp(11.0, 24.0),
        }
    }

    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    pub fn set_theme(&mut self, theme: Theme) {
        self.theme = theme;
    }

    pub fn family(&self) -> &str {
        &self.family
    }

    fn scale(&self, width: u32, height: u32) -> f32 {
        (width as f32 / 1920.0)
            .min(height as f32 / 1080.0)
            .clamp(0.75, 3.0)
    }

    /// Measures a single line of text in pixels.
    pub fn measure(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut buffer = self.buffer(text, size, weight);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
            .layout_runs()
            .next()
            .map(|run| run.line_w)
            .unwrap_or(0.0)
            .ceil()
    }

    fn buffer(&mut self, text: &str, size: f32, weight: Weight) -> Buffer {
        let attrs = Attrs::new()
            .family(Family::Name(&self.family))
            .weight(weight);
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.35));
        buffer.set_size(&mut self.fonts, None, None);
        buffer.set_text(&mut self.fonts, text, &attrs, Shaping::Advanced);
        buffer
    }

    /// Trims text with an ellipsis until it fits in 'max'.
    pub fn fit(&mut self, text: &str, max: f32, size: f32, weight: Weight) -> String {
        if self.measure(text, size, weight) <= max {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        // The longest prefix that still fits once an ellipsis is appended.
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let candidate: String = chars[..mid].iter().collect::<String>() + "...";
            if self.measure(&candidate, size, weight) <= max {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        if lo == 0 {
            return "...".into();
        }
        chars[..lo].iter().collect::<String>() + "..."
    }

    /// Greedy word wrap to a pixel width, at most 'max_lines' lines.
    pub fn wrap(
        &mut self,
        text: &str,
        max: f32,
        size: f32,
        weight: Weight,
        max_lines: usize,
    ) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        'outer: for paragraph in text.split('\n') {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let candidate = if line.is_empty() {
                    word.to_string()
                } else {
                    format!("{line} {word}")
                };
                if self.measure(&candidate, size, weight) <= max || line.is_empty() {
                    line = candidate;
                } else {
                    lines.push(std::mem::take(&mut line));
                    line = word.to_string();
                }
                if lines.len() == max_lines {
                    break 'outer;
                }
            }
            lines.push(line);
            if lines.len() >= max_lines {
                break;
            }
        }
        if lines.len() > max_lines {
            lines.truncate(max_lines);
        }
        if let Some(last) = lines.last_mut() {
            *last = self.fit(last, max, size, weight);
        }
        lines
    }

    /// Computes where everything goes.
    pub fn layout(&mut self, view: &OverlayView, width: u32, height: u32) -> Layout {
        let s = self.scale(width, height);
        let size = (self.base_size * s).max(12.0);
        let mut layout = Layout {
            width,
            height,
            bar: None,
            card: None,
            buttons: Vec::new(),
            pause: None,
            stop: None,
            visible: view.state.is_visible(),
            lines: None,
        };
        if !layout.visible {
            return layout;
        }
        let pad = (10.0 * s).max(6.0);
        // With a chat bubble the bar is wider so the reply has room.
        let bar_w = (width as f32 - 16.0 * s).min(if view.bubble.is_some() {
            960.0 * s
        } else {
            880.0 * s
        });
        let bar_x = (width as f32 - bar_w) / 2.0;
        let bar_y = 8.0 * s;
        let row = 44.0 * s;
        let detail_row = if view.detail.is_some() { 22.0 * s } else { 0.0 };
        let bubble = self.bubble_height(view, bar_w - 48.0 * s, s);
        let bar = Rect::new(
            bar_x.round() as i32,
            bar_y.round() as i32,
            bar_w.round() as i32,
            (row + detail_row + bubble).round() as i32,
        );
        let btn_h = (30.0 * s).round() as i32;
        let btn_w = (64.0 * s).round() as i32;
        let btn_y = bar.y + (row as i32 - btn_h) / 2;
        let stop = Rect::new(bar.right() - pad as i32 - btn_w, btn_y, btn_w, btn_h);
        let pause = Rect::new(stop.x - (6.0 * s) as i32 - btn_w, btn_y, btn_w, btn_h);
        layout.bar = Some(bar);
        // Once the task is over there is nothing left to pause or stop.
        if !matches!(view.state, State::Done | State::Error) {
            layout.stop = Some(stop);
            layout.pause = Some(pause);
        }

        if let Some(card) = &view.confirm {
            let inset = pad * 1.6;
            let card_w = (560.0 * s).min(bar_w);
            let inner = card_w - 2.0 * inset;
            let title_size = size * 1.2;
            let small = (size * 0.88).max(11.5);
            let body = self.wrap(&card.body, inner, size, Weight::NORMAL, 4);
            let context = card
                .context
                .as_ref()
                .map(|c| self.wrap(&format!("Request: {c}"), inner, small, Weight::NORMAL, 2))
                .unwrap_or_default();
            let why = card
                .why
                .as_ref()
                .map(|w| self.wrap(w, inner, small, Weight::NORMAL, 3))
                .unwrap_or_default();
            let button_h = (36.0 * s).round() as i32;
            let mut h = inset;
            h += line_h(title_size) + 4.0 * s;
            h += body.len() as f32 * line_h(size) + 4.0 * s;
            if !context.is_empty() {
                h += context.len() as f32 * line_h(small) + 2.0 * s;
            }
            if !why.is_empty() {
                h += why.len() as f32 * line_h(small);
            }
            h += 10.0 * s + button_h as f32;
            h += inset;
            let card_y = (((height as f32) * 0.5 - h / 2.0).round() as i32).max(bar.bottom() + 12);
            let card_rect = Rect::new(
                ((width as f32 - card_w) / 2.0).round() as i32,
                card_y,
                card_w.round() as i32,
                h.round() as i32,
            );
            let mut widths: Vec<i32> = card
                .options
                .iter()
                .map(|o| {
                    let label_w =
                        self.measure(Self::button_label(*o), small, Weight::MEDIUM) as i32;
                    cmp::max((88.0 * s) as i32, label_w + 2 * (12.0 * s) as i32)
                })
                .collect();
            let gap = (8.0 * s) as i32;
            let available = card_rect.w - 2 * inset as i32 - gap * (card.options.len() as i32 - 1);
            let total: i32 = widths.iter().sum();
            let slack = (available - total).max(0) / card.options.len() as i32;
            let mut x = card_rect.x + inset as i32;
            let y = card_rect.bottom() - inset as i32 - button_h;
            for (w, option) in widths.iter_mut().zip(&card.options) {
                *w += slack;
                layout
                    .buttons
                    .push((Rect::new(x, y, *w, button_h), *option));
                x += *w + gap;
            }
            layout.card = Some(card_rect);
            layout.lines = Some(CardLines {
                title_size,
                size,
                small,
                body,
                context,
                why,
            });
        }
        layout
    }

    /// Height of the chat bubble under the status row, including its padding.
    fn bubble_height(&mut self, view: &OverlayView, max_width: f32, s: f32) -> f32 {
        let Some(bubble) = view.bubble.as_deref().filter(|b| !b.trim().is_empty()) else {
            return 0.0;
        };
        let text_size = (self.base_size * s * 1.25).max(16.0);
        let lines = self.wrap(bubble, max_width, text_size, Weight::NORMAL, 8);
        lines.len() as f32 * line_h(text_size) + 16.0 * s
    }

    fn button_label(option: ConfirmOption) -> &'static str {
        match option {
            ConfirmOption::Approve => "Approve (Y)",
            ConfirmOption::Deny => "Deny (N)",
            ConfirmOption::ApproveForTask => "This kind, for the task (T)",
            ConfirmOption::Extend => "Extend the budget (E)",
            ConfirmOption::Stop => "Stop (Esc)",
        }
    }

    /// Draws the view into a new straight-alpha image.
    pub fn render(
        &mut self,
        view: &OverlayView,
        width: u32,
        height: u32,
        focus: Option<usize>,
    ) -> RgbaImage {
        let mut pixmap =
            Pixmap::new(width, height).unwrap_or_else(|| Pixmap::new(1, 1).expect("1x1 pixmap"));
        let layout = self.layout(view, width, height);
        if layout.visible {
            let s = self.scale(width, height);
            let size = (self.base_size * s).max(12.0);
            let small = (size * 0.88).max(11.5);
            let pad = (10.0 * s).max(6.0);
            let row = 44.0 * s;
            let t = self.theme;
            if let Some(bar) = layout.bar {
                self.panel(&mut pixmap, bar, 6.0 * s, t.surface, t.opacity, t.border);
                let ind = (12.0 * s).max(10.0) as i32;
                let indicator = Rect::new(
                    bar.x + (12.0 * s) as i32,
                    bar.y + (row as i32 - ind) / 2,
                    ind,
                    ind,
                );
                self.indicator(&mut pixmap, indicator, view.state, t);
                let text_top = bar.y as f32 + (row - line_h(size)) / 2.0;
                let mut x = indicator.right() as f32 + 8.0 * s;
                x += self.text(
                    &mut pixmap,
                    view.state.label(),
                    x,
                    text_top,
                    size,
                    Weight::MEDIUM,
                    t.text,
                ) + 8.0 * s;
                let left = x;
                let right = layout
                    .pause
                    .map(|r| r.x as f32 - 8.0 * s)
                    .unwrap_or(bar.right() as f32 - pad);
                let meter = Self::meter_text(view);
                let meter_w = meter
                    .as_ref()
                    .map(|m| self.measure(m, small, Weight::NORMAL))
                    .unwrap_or(0.0);
                let headline_max = (right
                    - left
                    - if meter.is_some() {
                        meter_w + 16.0 * s
                    } else {
                        0.0
                    })
                .max(0.0);
                let headline = self.fit(&view.headline, headline_max, size, Weight::NORMAL);
                self.text(
                    &mut pixmap,
                    &headline,
                    left,
                    text_top,
                    size,
                    Weight::NORMAL,
                    t.text,
                );
                if let (Some(meter), true) = (meter, right - left > meter_w + 40.0) {
                    self.text(
                        &mut pixmap,
                        &meter,
                        right - meter_w,
                        bar.y as f32 + (row - line_h(small)) / 2.0 + 1.0,
                        small,
                        Weight::NORMAL,
                        t.muted,
                    );
                }
                if let Some(pause) = layout.pause {
                    let label = if view.state == State::Paused {
                        "Resume"
                    } else {
                        "Pause"
                    };
                    self.button(
                        &mut pixmap,
                        pause,
                        label,
                        small,
                        t,
                        false,
                        false,
                        focus == Some(usize::MAX - 1),
                    );
                }
                if let Some(stop) = layout.stop {
                    self.button(
                        &mut pixmap,
                        stop,
                        "Stop",
                        small,
                        t,
                        false,
                        false,
                        focus == Some(usize::MAX),
                    );
                }
                let mut after_detail =
                    bar.y as f32 + 44.0 * s + if view.detail.is_some() { 22.0 * s } else { 0.0 };
                if let Some(bubble) = view.bubble.as_deref().filter(|b| !b.trim().is_empty()) {
                    let text_size = (self.base_size * s * 1.25).max(16.0);
                    let lines = self.wrap(
                        bubble,
                        bar.w as f32 - 48.0 * s,
                        text_size,
                        Weight::NORMAL,
                        8,
                    );
                    for line in &lines {
                        self.text(
                            &mut pixmap,
                            line,
                            bar.x as f32 + 24.0 * s,
                            after_detail + 8.0 * s,
                            text_size,
                            Weight::NORMAL,
                            t.text,
                        );
                        after_detail += line_h(text_size);
                    }
                }
                if let Some(detail) = &view.detail {
                    let mut detail = detail.clone();
                    if let Some(target) = view
                        .target
                        .as_deref()
                        .filter(|t| !t.is_empty() && view.state != State::Decision)
                    {
                        detail = format!("{detail}   in {target}");
                    }
                    let text = self.fit(&detail, bar.w as f32 - 24.0 * s, small, Weight::NORMAL);
                    self.text(
                        &mut pixmap,
                        &text,
                        bar.x as f32 + 12.0 * s,
                        bar.y as f32 + row + (22.0 * s - line_h(small)) / 2.0,
                        small,
                        Weight::NORMAL,
                        t.muted,
                    );
                }
            }
            for annotation in &view.annotations {
                self.annotation(
                    &mut pixmap,
                    annotation.shape,
                    annotation.rect,
                    annotation.label.as_deref(),
                    &t,
                    s,
                );
            }
            if let (Some(card), Some(lines), Some(confirm)) =
                (layout.card, &layout.lines, &view.confirm)
            {
                let inset = pad * 1.6;
                let title_color = if confirm.tone == Tone::Decision {
                    t.accent
                } else {
                    t.text
                };
                self.panel(&mut pixmap, card, 10.0 * s, t.surface, 1.0, t.border);
                let inner = card.w as f32 - 2.0 * inset;
                let x = card.x as f32 + inset;
                let mut y = card.y as f32 + inset;
                let title = self.fit(&confirm.title, inner, lines.title_size, Weight::BOLD);
                self.text(
                    &mut pixmap,
                    &title,
                    x,
                    y,
                    lines.title_size,
                    Weight::BOLD,
                    title_color,
                );
                y += line_h(lines.title_size) + 4.0 * s;
                for line in &lines.body {
                    self.text(&mut pixmap, line, x, y, lines.size, Weight::NORMAL, t.text);
                    y += line_h(lines.size);
                }
                y += 4.0 * s;
                for line in &lines.context {
                    self.text(
                        &mut pixmap,
                        line,
                        x,
                        y,
                        lines.small,
                        Weight::NORMAL,
                        t.muted,
                    );
                    y += line_h(lines.small);
                }
                if !lines.context.is_empty() {
                    y += 2.0 * s;
                }
                for line in &lines.why {
                    self.text(
                        &mut pixmap,
                        line,
                        x,
                        y,
                        lines.small,
                        Weight::NORMAL,
                        t.muted,
                    );
                    y += line_h(lines.small);
                }
                for (i, (rect, option)) in layout.buttons.iter().enumerate() {
                    self.button(
                        &mut pixmap,
                        *rect,
                        Self::button_label(*option),
                        lines.small,
                        t,
                        i == 0,
                        confirm.tone == Tone::Decision,
                        focus == Some(i),
                    );
                }
            }
        }
        RgbaImage {
            width,
            height,
            data: pixmap.take_demultiplied(),
        }
    }

    fn meter_text(view: &OverlayView) -> Option<String> {
        if !matches!(
            view.state,
            State::Listening | State::Thinking | State::Acting | State::Paused | State::Decision
        ) {
            return None;
        }
        let m = &view.meter;
        let mut parts = Vec::new();
        if m.max_steps > 0 {
            parts.push(format!("step {}/{}", m.step, m.max_steps));
        }
        if m.elapsed_seconds > 0 {
            parts.push(format!("{}s", m.elapsed_seconds));
        }
        if m.tokens > 0 {
            parts.push(if m.tokens >= 1000 {
                format!("{:.1}k tok", m.tokens as f64 / 1000.0)
            } else {
                format!("{} tok", m.tokens)
            });
        }
        if let Some(c) = m.cost {
            parts.push(format!("${c:.3}"));
        }
        (!parts.is_empty()).then(|| parts.join(" | "))
    }

    fn panel(
        &self,
        pixmap: &mut Pixmap,
        rect: Rect,
        radius: f32,
        surface: Rgb,
        opacity: f32,
        border: Rgb,
    ) {
        let Some(skia) = tiny_skia::IntRect::from_ltrb(rect.x, rect.y, rect.right(), rect.bottom())
        else {
            return;
        };
        let Some(path) = rounded_rect(skia.to_rect(), radius) else {
            return;
        };
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(
            surface[0],
            surface[1],
            surface[2],
            (opacity.clamp(0.0, 1.0) * 255.0) as u8,
        );
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        paint.set_color_rgba8(border[0], border[1], border[2], 255);
        pixmap.stroke_path(
            &path,
            &paint,
            &Stroke {
                width: 1.0,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }

    fn rect_path(rect: Rect) -> Option<Path> {
        let skia = tiny_skia::IntRect::from_ltrb(rect.x, rect.y, rect.right(), rect.bottom())?;
        Some(PathBuilder::from_rect(skia.to_rect()))
    }

    fn fill(&self, pixmap: &mut Pixmap, rect: Rect, color: Rgb) {
        if let Some(path) = Self::rect_path(rect) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(color[0], color[1], color[2], 255);
            pixmap.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    /// Shape-coded indicator so state never relies on colour alone.
    fn indicator(&self, pixmap: &mut Pixmap, r: Rect, state: State, t: Theme) {
        let c = match state {
            State::Decision => t.accent,
            State::Paused => t.muted,
            _ => t.text,
        };
        match state {
            State::Acting | State::Error => {
                self.fill(pixmap, r, c);
                if state == State::Error {
                    self.fill(
                        pixmap,
                        Rect::new(r.x + 2, r.y + r.h / 2 - 1, r.w - 4, 2),
                        t.surface,
                    );
                    self.fill(
                        pixmap,
                        Rect::new(r.x + r.w / 2 - 1, r.y + 2, 2, r.h - 4),
                        t.surface,
                    );
                }
            }
            State::Thinking => {
                self.fill(pixmap, r, c);
                self.fill(
                    pixmap,
                    Rect::new(r.x + 2, r.y + 2, r.w - 4, r.h - 4),
                    t.surface,
                );
                self.fill(
                    pixmap,
                    Rect::new(r.x + 2, r.y + r.h / 2, r.w - 4, r.h / 2 - 2),
                    c,
                );
            }
            State::Paused => {
                self.fill(pixmap, Rect::new(r.x, r.y, r.w / 3, r.h), c);
                self.fill(pixmap, Rect::new(r.x + 2 * r.w / 3, r.y, r.w / 3, r.h), c);
            }
            State::Listening => {
                for (i, h) in [0.5f32, 1.0, 0.7].iter().enumerate() {
                    let h = (r.h as f32 * h) as i32;
                    self.fill(
                        pixmap,
                        Rect::new(r.x + i as i32 * (r.w / 3), r.y + r.h - h, r.w / 3 - 1, h),
                        c,
                    );
                }
            }
            State::Decision => {
                self.fill(pixmap, Rect::new(r.x + r.w / 4, r.y, r.w / 2, r.h), c);
                self.fill(pixmap, Rect::new(r.x, r.y + r.h / 4, r.w, r.h / 2), c);
                self.fill(
                    pixmap,
                    Rect::new(r.x + r.w / 2 - 1, r.y + 3, 2, r.h / 2 - 3),
                    t.surface,
                );
                self.fill(
                    pixmap,
                    Rect::new(r.x + r.w / 2 - 1, r.y + r.h - 5, 2, 2),
                    t.surface,
                );
            }
            State::Done => {
                self.fill(pixmap, r, c);
                self.fill(
                    pixmap,
                    Rect::new(r.x + 2, r.y + 2, r.w - 4, r.h - 4),
                    t.surface,
                );
                self.fill(
                    pixmap,
                    Rect::new(r.x + r.w / 2 - 2, r.y + r.h / 2 - 2, 4, 4),
                    c,
                );
            }
            State::Idle => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn button(
        &mut self,
        pixmap: &mut Pixmap,
        rect: Rect,
        label: &str,
        size: f32,
        t: Theme,
        primary: bool,
        decision: bool,
        focused: bool,
    ) {
        let (fill, text) = if primary && decision {
            (t.accent, t.on_accent)
        } else if primary {
            (t.text, t.surface)
        } else {
            (t.surface, t.text)
        };
        let Some(skia) = tiny_skia::IntRect::from_ltrb(rect.x, rect.y, rect.right(), rect.bottom())
        else {
            return;
        };
        let Some(path) = rounded_rect(skia.to_rect(), 6.0) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(fill[0], fill[1], fill[2], if primary { 255 } else { 235 });
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
        if !primary {
            paint.set_color_rgba8(t.border[0], t.border[1], t.border[2], 255);
            pixmap.stroke_path(
                &path,
                &paint,
                &Stroke {
                    width: 1.0,
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
        if focused {
            paint.set_color_rgba8(t.text[0], t.text[1], t.text[2], 255);
            pixmap.stroke_path(
                &path,
                &paint,
                &Stroke {
                    width: 2.0,
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
        let w = self.measure(label, size, Weight::MEDIUM);
        let x = rect.x as f32 + (rect.w as f32 - w) / 2.0;
        let y = rect.y as f32 + (rect.h as f32 - line_h(size)) / 2.0;
        self.text(pixmap, label, x, y, size, Weight::MEDIUM, text);
    }

    fn annotation(
        &mut self,
        pixmap: &mut Pixmap,
        shape: Shape,
        rect: Rect,
        label: Option<&str>,
        t: &Theme,
        s: f32,
    ) {
        let pad = 4.0 * s;
        let Some(skia) = tiny_skia::IntRect::from_ltrb(
            rect.x - pad as i32,
            rect.y - pad as i32,
            rect.right() + pad as i32,
            rect.bottom() + pad as i32,
        ) else {
            return;
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(t.mark_shadow[0], t.mark_shadow[1], t.mark_shadow[2], 200);
        let (outer, inner) = (
            Stroke {
                width: 5.0 * s,
                ..Stroke::default()
            },
            Stroke {
                width: 2.5 * s,
                ..Stroke::default()
            },
        );
        let path = match shape {
            Shape::Box => rounded_rect(skia.to_rect(), 4.0),
            Shape::Circle | Shape::Arrow => PathBuilder::from_oval(skia.to_rect()),
        };
        if let Some(path) = path {
            pixmap.stroke_path(&path, &paint, &outer, Transform::identity(), None);
            paint.set_color_rgba8(t.mark[0], t.mark[1], t.mark[2], 255);
            pixmap.stroke_path(&path, &paint, &inner, Transform::identity(), None);
        }
        if let Some(label) = label.filter(|l| !l.trim().is_empty()) {
            let size = (self.base_size * s).max(12.0);
            let w = self.measure(label, size, Weight::MEDIUM) + 12.0 * s;
            let h = (line_h(size) + 6.0 * s).round() as i32;
            let x = (rect.x as f32)
                .min(pixmap.width() as f32 - w)
                .max(0.0)
                .round() as i32;
            let y = (rect.y - h - (6.0 * s) as i32).max(0);
            let tag = Rect::new(x, y, w as i32, h);
            self.panel(pixmap, tag, 4.0, t.surface, 0.96, t.mark);
            self.text(
                pixmap,
                label,
                tag.x as f32 + 6.0 * s,
                tag.y as f32 + (h as f32 - line_h(size)) / 2.0,
                size,
                Weight::MEDIUM,
                t.text,
            );
        }
    }

    /// Draws one line of text into any pixmap with its top edge at 'y' (source-over, straight alpha out).
    /// Returns the advance width. Used for the overlay and for painting demo screens.
    #[allow(clippy::too_many_arguments)] // a text run needs all of these; a struct would not make call sites clearer
    pub fn draw_text(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        weight: Weight,
        color: Rgb,
    ) -> f32 {
        self.text(pixmap, text, x, y, size, weight, color)
    }

    /// Draws one line with its top edge at 'y'. Returns the advance width.
    #[allow(clippy::too_many_arguments)]
    fn text(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        weight: Weight,
        color: Rgb,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut buffer = self.buffer(text, size, weight);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let (width, line_top) = buffer
            .layout_runs()
            .next()
            .map(|run| (run.line_w, run.line_top))
            .unwrap_or((0.0, 0.0));
        let ox = x.round() as i32;
        let oy = y.round() as i32 - line_top.round() as i32;
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        buffer.draw(
            &mut self.fonts,
            &mut self.swash,
            cosmic_text::Color::rgb(color[0], color[1], color[2]),
            |px, py, _, _, c: cosmic_text::Color| {
                let (gx, gy) = (px + ox, py + oy);
                if gx < 0 || gy < 0 || gx >= w || gy >= h {
                    return;
                }
                let (r, g, b, a) = c.as_rgba_tuple();
                if a == 0 {
                    return;
                }
                let i = ((gy * w + gx) * 4) as usize;
                let d = &mut pixmap.data_mut()[i..i + 4];
                let sa = a as u32;
                let da = d[3] as u32;
                let out_a = sa + da * (255 - sa) / 255;
                if out_a == 0 {
                    return;
                }
                for (k, channel) in [r, g, b].into_iter().enumerate() {
                    let src = channel as u32 * sa / 255;
                    let dst = d[k] as u32 * (255 - sa) / 255;
                    d[k] = ((src + dst) * 255 / out_a) as u8;
                }
                d[3] = out_a as u8;
            },
        );
        width
    }
}

/// A rounded rectangle path with cubic corners.
fn rounded_rect(rect: SkiaRect, radius: f32) -> Option<Path> {
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let rad = radius
        .min(rect.width() / 2.0)
        .min(rect.height() / 2.0)
        .max(0.0);
    let k = 0.5523 * rad;
    let mut pb = PathBuilder::new();
    pb.move_to(l + rad, t);
    pb.line_to(r - rad, t);
    pb.cubic_to(r - rad + k, t, r, t + rad - k, r, t + rad);
    pb.line_to(r, b - rad);
    pb.cubic_to(r, b - rad + k, r - rad + k, b, r - rad, b);
    pb.line_to(l + rad, b);
    pb.cubic_to(l + rad - k, b, l, b - rad + k, l, b - rad);
    pb.line_to(l, t + rad);
    pb.cubic_to(l, t + rad - k, l + rad - k, t, l + rad, t);
    pb.close();
    pb.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic_text::Weight;
    use wingsuit_core::action::Risk;
    use wingsuit_core::ui::{Annotation, ConfirmCard, Meter};

    fn view(state: State) -> OverlayView {
        OverlayView {
            state,
            headline: "Step 3: opening the export dialog".into(),
            detail: Some("click at (120, 80)".into()),
            bubble: Some("Opening the export dialog, then I will pick PDF.".into()),
            annotations: vec![],
            confirm: None,
            meter: Meter {
                step: 3,
                max_steps: 40,
                elapsed_seconds: 12,
                tokens: 5300,
                cost: Some(0.0412),
            },
            target: Some("editor notes.txt".into()),
        }
    }

    fn decision() -> OverlayView {
        let mut v = view(State::Decision);
        v.headline = "About to send something".into();
        v.detail = None;
        v.confirm = Some(ConfirmCard::for_risk(
            Risk::Send,
            &wingsuit_core::action::Action::click(300, 500),
            "reply to Sam about the invoice and attach last quarter's numbers",
            "gated as confirm",
            true,
        ));
        v
    }

    fn snapshot(name: &str, image: &RgbaImage) {
        if std::env::var_os("WINGSUIT_OVERLAY_SNAPSHOTS").is_none() {
            return;
        }
        let dir = std::path::Path::new("/tmp/opencode/wingsuit-overlay");
        std::fs::create_dir_all(dir).unwrap();
        // Composite over a mid-tone backdrop so alpha shows up in an image viewer.
        let mut out = image::RgbaImage::from_pixel(
            image.width,
            image.height,
            image::Rgba([96, 120, 140, 255]),
        );
        for (px, dst) in image.data.as_chunks::<4>().0.iter().zip(out.pixels_mut()) {
            let a = px[3] as u32;
            for k in 0..3 {
                dst.0[k] = ((px[k] as u32 * a + dst.0[k] as u32 * (255 - a)) / 255) as u8;
            }
        }
        let mut bytes = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut bytes),
            out.as_raw(),
            image.width,
            image.height,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
        std::fs::write(dir.join(format!("{name}.png")), bytes).unwrap();
    }

    #[test]
    fn idle_is_blank() {
        let mut r = Renderer::new(Theme::default(), &OverlayPrefs::default());
        let img = r.render(&OverlayView::idle(), 640, 360, None);
        assert!(img.is_blank());
        assert_eq!((img.width, img.height), (640, 360));
    }

    #[test]
    fn bar_lays_out_with_usable_buttons() {
        let mut r = Renderer::new(Theme::default(), &OverlayPrefs::default());
        let v = view(State::Acting);
        let layout = r.layout(&v, 1920, 1080);
        let bar = layout.bar.expect("bar visible");
        let stop = layout.stop.unwrap();
        let pause = layout.pause.unwrap();
        assert!(stop.h >= 30 && stop.w >= 62, "buttons stay clickable");
        assert!(bar.contains(stop.center()));
        assert_eq!(
            layout.hit(stop.center().x, stop.center().y),
            Some(Hit::Stop)
        );
        assert_eq!(
            layout.hit(pause.center().x, pause.center().y),
            Some(Hit::Pause)
        );
        assert_eq!(
            layout.hit(bar.x + 40, bar.y + bar.h - 2),
            None,
            "the rest of the bar is inert"
        );
        assert_eq!(layout.hit(5, 1000), None, "outside passes through to apps");
        let img = r.render(&v, 1920, 1080, None);
        assert!(!img.is_blank());
        snapshot("acting-1920", &img);
        let small = r.render(&v, 1280, 720, None);
        snapshot("acting-1280", &small);
        let tiny = r.render(&v, 800, 600, None);
        snapshot("acting-800", &tiny);
    }

    #[test]
    fn decision_card_exposes_every_option_as_a_target() {
        let mut r = Renderer::new(Theme::default(), &OverlayPrefs::default());
        let v = decision();
        let layout = r.layout(&v, 1920, 1080);
        let card = layout.card.expect("card visible");
        assert!(card.y > layout.bar.unwrap().bottom());
        let options: Vec<ConfirmOption> = layout.buttons.iter().map(|(_, o)| *o).collect();
        assert_eq!(
            options,
            vec![
                ConfirmOption::Approve,
                ConfirmOption::Deny,
                ConfirmOption::ApproveForTask,
                ConfirmOption::Stop
            ]
        );
        let (first, _) = layout.buttons[0];
        assert!(first.h >= 36);
        assert!(
            first.right() <= card.right(),
            "buttons stay inside the card"
        );
        assert_eq!(
            layout.hit(first.center().x, first.center().y),
            Some(Hit::Button(ConfirmOption::Approve))
        );
        let img = r.render(&v, 1920, 1080, Some(0));
        snapshot("decision-1920", &img);
        let img = r.render(&v, 1024, 768, None);
        snapshot("decision-1024", &img);
    }

    #[test]
    fn every_state_renders_something() {
        let mut r = Renderer::new(Theme::default(), &OverlayPrefs::default());
        for state in [
            State::Listening,
            State::Thinking,
            State::Acting,
            State::Paused,
            State::Decision,
            State::Done,
            State::Error,
        ] {
            let mut v = view(state);
            v.confirm = None;
            if state == State::Error {
                v.detail = Some("model provider failed: HTTP 401".into());
            }
            let img = r.render(&v, 1280, 720, None);
            assert!(!img.is_blank(), "{state:?}");
            if state == State::Paused {
                assert!(r.layout(&v, 1280, 720).pause.is_some());
                snapshot("paused-1280", &img);
            }
            if state == State::Done {
                snapshot("done-1280", &img);
            }
        }
    }

    #[test]
    fn annotations_and_text_fitting() {
        let mut r = Renderer::new(Theme::default(), &OverlayPrefs::default());
        let mut v = view(State::Acting);
        v.annotations = vec![
            Annotation {
                shape: Shape::Circle,
                rect: Rect::new(400, 300, 160, 48),
                label: Some("Click here".into()),
            },
            Annotation {
                shape: Shape::Box,
                rect: Rect::new(10, 10, 80, 30),
                label: None,
            },
        ];
        let img = r.render(&v, 1280, 720, None);
        snapshot("annotated-1280", &img);
        assert!(!img.is_blank());
        let fitted = r.fit(
            "a very long headline that cannot possibly fit",
            120.0,
            15.0,
            Weight::NORMAL,
        );
        assert!(fitted.ends_with("..."));
        assert!(r.measure(&fitted, 15.0, Weight::NORMAL) <= 120.0);
        let wrapped = r.wrap(
            "one two three four five six seven eight",
            90.0,
            15.0,
            Weight::NORMAL,
            3,
        );
        assert!(wrapped.len() >= 2 && wrapped.len() <= 3);
    }

    #[test]
    fn argb_conversion_unpremultiplies() {
        let img = RgbaImage {
            width: 1,
            height: 1,
            data: vec![200, 100, 50, 128],
        };
        assert_eq!(img.to_argb8888(), vec![50, 100, 200, 128]);
    }
}
