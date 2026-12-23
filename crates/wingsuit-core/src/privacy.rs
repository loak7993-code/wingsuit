//! The privacy filter: the one place a captured frame becomes something a
//! model or the grounder may see. Other windows are blanked and the frame is
//! cut down to the window the operator works in before it exists as a
//! [PrivateFrame], which has no public constructor. Whatever holds one never
//! saw an unmasked pixel.

use crate::frame::{Frame, Point, Rect, ViewGeom, WindowInfo};
use crate::policy::Scope;

/// What a frame may show of the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Privacy {
    pub scope: Scope,
    /// Blank every window other than the focused one, when the platform knows where they are.
    pub mask_other_windows: bool,
}

impl Privacy {
    pub const ACTIVE_WINDOW: Privacy = Privacy {
        scope: Scope::ActiveWindow,
        mask_other_windows: true,
    };
}

/// A frame that is safe to hand to a model or to the grounder: other windows
/// blanked, cut to the active window.
#[derive(Debug, Clone)]
pub struct PrivateFrame {
    frame: Frame,
    /// Where the frame starts inside the capture, in capture pixels.
    origin: Point,
    window: WindowInfo,
    /// Sequence number of the capture frame this was made from.
    source_seq: u64,
}

/// The part of the capture, in capture pixels, that the agent may look at:
/// the focused window when its geometry is known and the scope asks for it,
/// else the whole output.
pub(crate) fn crop_rect(
    frame: &Frame,
    window: &WindowInfo,
    scope: Scope,
    logical: Option<(u32, u32)>,
) -> Rect {
    if scope == Scope::ActiveWindow
        && let (Some(rect), Some((lw, lh))) = (window.geometry, logical)
        && lw > 0
        && lh > 0
        && !rect.is_empty()
    {
        let sx = frame.width as f64 / lw as f64;
        let sy = frame.height as f64 / lh as f64;
        let px = Rect::new(
            (rect.x as f64 * sx).round() as i32,
            (rect.y as f64 * sy).round() as i32,
            (rect.w as f64 * sx).round() as i32,
            (rect.h as f64 * sy).round() as i32,
        );
        let visible = px.intersection(&Rect::new(0, 0, frame.width as i32, frame.height as i32));
        if !visible.is_empty() {
            return visible;
        }
    }
    Rect::new(0, 0, frame.width as i32, frame.height as i32)
}

/// Blanks every rect, in capture pixels. The raw frame is left as it was.
pub(crate) fn mask(raw: &Frame, occluders: &[Rect]) -> Frame {
    let mut frame = raw.clone();
    for r in occluders {
        frame.fill(*r, [0, 0, 0]);
    }
    frame
}

/// Cuts an already masked frame down to the agent's view of it.
pub(crate) fn cut(masked: Frame, window: &WindowInfo, crop: Rect) -> PrivateFrame {
    let mut frame = masked.crop(crop);
    // The crop moved the masks with the pixels; keep only what lies inside.
    let bounds = Rect::new(0, 0, frame.width as i32, frame.height as i32);
    frame.masks = std::mem::take(&mut frame.masks)
        .iter()
        .map(|m| m.intersection(&bounds))
        .filter(|m| !m.is_empty())
        .collect();
    PrivateFrame {
        frame,
        origin: Point::new(crop.x, crop.y),
        window: window.clone(),
        source_seq: masked.seq,
    }
}

/// Makes one captured frame private: cut to the view first, then every other
/// window inside that view is blanked. The order does not change a pixel
/// (`mask` followed by `cut` gives the same frame); it saves a copy of the
/// whole output on every frame of the stream.
pub fn prepare(
    raw: &Frame,
    window: &WindowInfo,
    occluders: &[Rect],
    privacy: Privacy,
    logical: Option<(u32, u32)>,
) -> PrivateFrame {
    let crop = crop_rect(raw, window, privacy.scope, logical);
    let mut frame = raw.crop(crop);
    if privacy.mask_other_windows {
        for r in occluders {
            let inside = r.intersection(&crop);
            if !inside.is_empty() {
                frame.fill(
                    Rect::new(inside.x - crop.x, inside.y - crop.y, inside.w, inside.h),
                    [0, 0, 0],
                );
            }
        }
    }
    PrivateFrame {
        frame,
        origin: Point::new(crop.x, crop.y),
        window: window.clone(),
        source_seq: raw.seq,
    }
}

impl PrivateFrame {
    /// The pixels: masked, cut to the view, at capture resolution.
    pub fn frame(&self) -> &Frame {
        &self.frame
    }

    /// Where the frame starts inside the capture, in capture pixels.
    pub fn origin(&self) -> Point {
        self.origin
    }

    /// The window this frame was cut to.
    pub fn window(&self) -> &WindowInfo {
        &self.window
    }

    pub fn source_seq(&self) -> u64 {
        self.source_seq
    }

    /// This frame's place inside the capture.
    pub fn capture_rect(&self) -> Rect {
        Rect::new(
            self.origin.x,
            self.origin.y,
            self.frame.width as i32,
            self.frame.height as i32,
        )
    }

    /// A point of this frame, in capture pixels.
    pub fn to_capture(&self, p: Point) -> Point {
        Point::new(p.x + self.origin.x, p.y + self.origin.y)
    }

    /// A point of the capture, in this frame's pixels.
    pub fn to_frame(&self, p: Point) -> Point {
        Point::new(p.x - self.origin.x, p.y - self.origin.y)
    }

    /// Whether both frames show the same window at the same place and size.
    /// A new title alone (a document saved, a tab switched) is not a change.
    pub fn shows_same_view(&self, window: &WindowInfo) -> bool {
        same_window(&self.window, window)
    }

    /// The image the model sees: shrunk to fit `max_width` on its longest
    /// side, with the geometry that maps its pixels back to the capture.
    pub fn model_image(&self, max_width: u32) -> (Frame, ViewGeom) {
        let mut scale = 1.0f32;
        let model = if self.frame.width > max_width || self.frame.height > max_width {
            let before = self.frame.width;
            let shrunk = self.frame.resize_max(max_width, max_width);
            scale = before as f32 / shrunk.width as f32;
            shrunk
        } else {
            self.frame.clone()
        };
        (
            model,
            ViewGeom {
                offset: self.origin,
                scale,
            },
        )
    }
}

/// Identity and geometry: the things that decide what a view shows.
fn same_window(a: &WindowInfo, b: &WindowInfo) -> bool {
    a.app_id == b.app_id && a.class == b.class && a.geometry == b.geometry
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOGICAL: Option<(u32, u32)> = Some((400, 300));

    fn raw() -> Frame {
        // The window's content is green, so a cut in the wrong place shows.
        let mut f = Frame::blank(400, 300, [30, 30, 36], 7);
        f.fill(Rect::new(100, 50, 200, 100), [10, 200, 40]);
        f.masks.clear();
        f
    }

    fn window(geometry: Rect) -> WindowInfo {
        WindowInfo {
            app_id: Some("editor".into()),
            class: Some("editor".into()),
            title: Some("notes.txt".into()),
            pid: None,
            geometry: Some(geometry),
        }
    }

    #[test]
    fn the_view_is_cut_to_the_window_and_every_other_window_in_it_is_blanked() {
        let occluders = [
            Rect::new(0, 0, 50, 300),
            Rect::new(250, 60, 100, 40),
            Rect::new(300, 0, 100, 300),
        ];
        let view = prepare(
            &raw(),
            &window(Rect::new(100, 50, 200, 100)),
            &occluders,
            Privacy::ACTIVE_WINDOW,
            LOGICAL,
        );
        assert_eq!((view.frame().width, view.frame().height), (200, 100));
        assert_eq!(view.origin(), Point::new(100, 50));
        assert_eq!(view.capture_rect(), Rect::new(100, 50, 200, 100));
        assert_eq!(view.frame().pixel(0, 0), Some([10, 200, 40]));
        assert_eq!(view.frame().pixel(149, 10), Some([10, 200, 40]));
        assert_eq!(
            view.frame().pixel(150, 10),
            Some([0, 0, 0]),
            "the other window"
        );
        assert_eq!(view.frame().pixel(199, 49), Some([0, 0, 0]));
        assert_eq!(view.frame().pixel(150, 51), Some([10, 200, 40]));
        assert_eq!(view.frame().masks, vec![Rect::new(150, 10, 50, 40)]);
        assert_eq!(view.source_seq(), 7);
        assert_eq!(view.to_capture(Point::new(3, 4)), Point::new(103, 54));
        assert_eq!(view.to_frame(Point::new(103, 54)), Point::new(3, 4));
    }

    #[test]
    fn cut_then_mask_and_mask_then_cut_give_the_same_pixels() {
        let w = window(Rect::new(100, 50, 200, 100));
        let occluders = [Rect::new(250, 60, 100, 40)];
        let fast = prepare(&raw(), &w, &occluders, Privacy::ACTIVE_WINDOW, LOGICAL);
        let slow = cut(
            mask(&raw(), &occluders),
            &w,
            crop_rect(&raw(), &w, Scope::ActiveWindow, LOGICAL),
        );
        assert_eq!(fast.frame().data, slow.frame().data);
        assert_eq!(fast.frame().masks, slow.frame().masks);
        assert_eq!(fast.origin(), slow.origin());
    }

    #[test]
    fn the_whole_output_is_shown_under_output_scope_with_others_still_masked() {
        let occluders = [Rect::new(300, 0, 100, 300)];
        let view = prepare(
            &raw(),
            &window(Rect::new(100, 50, 200, 100)),
            &occluders,
            Privacy {
                scope: Scope::Output,
                mask_other_windows: true,
            },
            LOGICAL,
        );
        assert_eq!((view.frame().width, view.frame().height), (400, 300));
        assert_eq!(view.origin(), Point::new(0, 0));
        assert_eq!(view.frame().pixel(350, 10), Some([0, 0, 0]));
        assert_eq!(view.frame().pixel(150, 60), Some([10, 200, 40]));
        let plain = prepare(
            &raw(),
            &window(Rect::new(100, 50, 200, 100)),
            &occluders,
            Privacy {
                scope: Scope::ActiveWindow,
                mask_other_windows: false,
            },
            LOGICAL,
        );
        assert_eq!(plain.frame().masks, Vec::<Rect>::new());
        assert_eq!((plain.frame().width, plain.frame().height), (200, 100));
    }

    #[test]
    fn a_window_the_capture_does_not_show_yields_the_whole_output() {
        let w = window(Rect::new(500, 400, 100, 100));
        let occluders = [Rect::new(0, 0, 10, 10)];
        let view = prepare(&raw(), &w, &occluders, Privacy::ACTIVE_WINDOW, LOGICAL);
        assert_eq!((view.frame().width, view.frame().height), (400, 300));
        assert_eq!(view.origin(), Point::new(0, 0));
        assert_eq!(
            view.frame().pixel(5, 5),
            Some([0, 0, 0]),
            "masks stay in place"
        );
        let unknown = prepare(
            &raw(),
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        );
        assert_eq!((unknown.frame().width, unknown.frame().height), (400, 300));
    }

    #[test]
    fn geometry_is_scaled_once_from_logical_to_capture_pixels() {
        let mut f = Frame::blank(800, 600, [1, 2, 3], 1);
        f.fill(Rect::new(200, 100, 400, 200), [200, 100, 50]);
        let view = prepare(
            &f,
            &window(Rect::new(100, 50, 200, 100)),
            &[],
            Privacy::ACTIVE_WINDOW,
            Some((400, 300)),
        );
        assert_eq!(view.capture_rect(), Rect::new(200, 100, 400, 200));
        assert_eq!(view.frame().pixel(0, 0), Some([200, 100, 50]));
    }

    #[test]
    fn the_model_image_shrinks_with_the_geometry_that_maps_it_back() {
        let f = Frame::blank(800, 400, [9, 9, 9], 3);
        let view = prepare(
            &f,
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        );
        let (model, geom) = view.model_image(1280);
        assert_eq!((model.width, model.height), (800, 400));
        assert_eq!(geom, ViewGeom::IDENTITY);
        let (model, geom) = view.model_image(400);
        assert_eq!((model.width, model.height), (400, 200));
        assert_eq!(geom.scale, 2.0);
        assert_eq!(geom.to_capture(Point::new(10, 20)), Point::new(20, 40));
    }

    #[test]
    fn a_new_title_is_the_same_view_a_new_place_is_not() {
        let a = window(Rect::new(100, 50, 200, 100));
        let view = prepare(&raw(), &a, &[], Privacy::ACTIVE_WINDOW, LOGICAL);
        let mut retitled = a.clone();
        retitled.title = Some("notes.txt *".into());
        assert!(view.shows_same_view(&retitled));
        assert!(!view.shows_same_view(&window(Rect::new(101, 50, 200, 100))));
        let mut other = a.clone();
        other.app_id = Some("browser".into());
        assert!(!view.shows_same_view(&other));
    }
}
