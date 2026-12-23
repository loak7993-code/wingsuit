//! The grounder: finds the pixels around a planned target again in a newer
//! frame, on the CPU, by normalized cross-correlation of a small grayscale
//! template. It only ever tracks a target the planner already saw, a few
//! pixels from where it was. Anything else counts as lost, and the planner is
//! asked again.

use crate::frame::{Frame, Point, Rect};

/// Half the side of the template cut around a target, in capture pixels.
pub const TEMPLATE_RADIUS: i32 = 20;
/// How far a target may have moved, in capture pixels, and still be followed.
pub const SEARCH_RADIUS: i32 = 24;
/// A match that scores below this is no match.
pub const MIN_SCORE: f32 = 0.9;
/// A second candidate this close to the best one makes the match ambiguous.
pub const MARGIN: f32 = 0.05;
/// A template whose brightness spreads less than this has no look of its own.
pub const MIN_SPREAD: f32 = 6.0;

/// The pixels around a target, cut from the frame the planner saw.
pub struct Template {
    gray: Vec<f32>,
    w: usize,
    h: usize,
    /// Length of the zero-mean template as a vector; zero for a flat one.
    norm: f32,
    /// Where the target sits inside the template.
    anchor: Point,
    /// Size of the frame this was cut from; a match must have it too.
    size: (u32, u32),
}

/// Where a template was found.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Match {
    /// The target, in the searched frame's pixels.
    pub at: Point,
    pub score: f32,
}

fn luma(rgb: [u8; 3]) -> f32 {
    ((u32::from(rgb[0]) * 54 + u32::from(rgb[1]) * 183 + u32::from(rgb[2]) * 19) >> 8) as f32
}

impl Template {
    /// Cuts around `target` (frame pixels). `None` when the target lies
    /// outside the frame or the pixels around it have no texture to match.
    pub fn cut(frame: &Frame, target: Point) -> Option<Template> {
        let bounds = Rect::new(0, 0, frame.width as i32, frame.height as i32);
        if !bounds.contains(target) {
            return None;
        }
        let rect = Rect::around(target, TEMPLATE_RADIUS * 2 + 1).intersection(&bounds);
        let (w, h) = (rect.w as usize, rect.h as usize);
        let mut gray = Vec::with_capacity(w * h);
        let mut mean = 0.0f32;
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                let l = luma(frame.pixel(x, y).unwrap_or([0, 0, 0]));
                gray.push(l);
                mean += l;
            }
        }
        mean /= (w * h) as f32;
        let mut norm = 0.0f32;
        for g in &mut gray {
            *g -= mean;
            norm += *g * *g;
        }
        let norm = norm.sqrt();
        if norm / ((w * h) as f32).sqrt() < MIN_SPREAD {
            return None;
        }
        Some(Template {
            gray,
            w,
            h,
            norm,
            anchor: Point::new(target.x - rect.x, target.y - rect.y),
            size: (frame.width, frame.height),
        })
    }

    pub fn size(&self) -> (usize, usize) {
        (self.w, self.h)
    }

    /// Looks for the template near `expected` (frame pixels), within
    /// `radius`. `None` when nothing scores high enough, when two places
    /// do equally well, or when the frame is not the size the template came from.
    pub fn locate(&self, frame: &Frame, expected: Point, radius: i32) -> Option<Match> {
        if (frame.width, frame.height) != self.size {
            return None;
        }
        let (fw, fh) = (frame.width as i32, frame.height as i32);
        let (tw, th) = (self.w as i32, self.h as i32);
        // Top-left corners that put the anchor within the radius of the expectation.
        let x0 = (expected.x - radius - self.anchor.x).clamp(0, fw - tw);
        let y0 = (expected.y - radius - self.anchor.y).clamp(0, fh - th);
        let x1 = (expected.x + radius - self.anchor.x).clamp(0, fw - tw);
        let y1 = (expected.y + radius - self.anchor.y).clamp(0, fh - th);
        if x1 < x0 || y1 < y0 {
            return None;
        }
        // Only the search area is converted, as its own small image.
        let (gw, gh) = ((x1 - x0 + tw) as usize, (y1 - y0 + th) as usize);
        let mut gray = Vec::with_capacity(gw * gh);
        for y in y0..y0 + gh as i32 {
            for x in x0..x0 + gw as i32 {
                gray.push(luma(frame.pixel(x, y).unwrap_or([0, 0, 0])));
            }
        }
        // Summed-area tables turn the mean and norm of every window into four lookups.
        let (sw, sh) = (gw + 1, gh + 1);
        let (mut sum, mut sq) = (vec![0f32; sw * sh], vec![0f32; sw * sh]);
        for j in 1..sh {
            for i in 1..sw {
                let l = gray[(j - 1) * gw + (i - 1)];
                let (above, left, corner) =
                    ((j - 1) * sw + i, j * sw + i - 1, (j - 1) * sw + i - 1);
                sum[j * sw + i] = l + sum[above] + sum[left] - sum[corner];
                sq[j * sw + i] = l * l + sq[above] + sq[left] - sq[corner];
            }
        }
        let (tw, th) = (self.w, self.h);
        let n = (tw * th) as f32;
        let area = |table: &[f32], i: usize, j: usize| -> f32 {
            table[(j + th) * sw + i + tw] + table[j * sw + i]
                - table[j * sw + i + tw]
                - table[(j + th) * sw + i]
        };
        let mut best: Option<(f32, Point)> = None;
        let mut second = f32::MIN;
        for j in 0..=(gh - th) {
            for i in 0..=(gw - tw) {
                let mut dot = 0.0f32;
                for ty in 0..th {
                    let row = (j + ty) * gw + i;
                    for tx in 0..tw {
                        dot += gray[row + tx] * self.gray[ty * tw + tx];
                    }
                }
                let s = area(&sum, i, j);
                let variance = (area(&sq, i, j) - s * s / n).max(0.0);
                let score = if variance > 1.0 {
                    dot / (self.norm * variance.sqrt())
                } else {
                    0.0
                };
                let at = Point::new(x0 + i as i32 + self.anchor.x, y0 + j as i32 + self.anchor.y);
                match best {
                    None => best = Some((score, at)),
                    // Another peak: the better one leads, the other one is the runner-up.
                    Some((top, there)) if apart(there, at, tw, th) => {
                        if score > top {
                            second = second.max(top);
                            best = Some((score, at));
                        } else {
                            second = second.max(score);
                        }
                    }
                    // The same peak, scored a little higher at this offset.
                    Some((top, _)) if score > top => best = Some((score, at)),
                    _ => {}
                }
            }
        }
        let (top, at) = best?;
        (top >= MIN_SCORE && second < top - MARGIN).then_some(Match { at, score: top })
    }
}

/// Whether two candidate positions are far enough apart to be two targets
/// rather than one peak.
fn apart(a: Point, b: Point, w: usize, h: usize) -> bool {
    (a.x - b.x).unsigned_abs() as usize > w / 2 || (a.y - b.y).unsigned_abs() as usize > h / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: u32 = 240;
    const H: u32 = 180;
    const PATCH: (i32, i32) = (96, 70);

    /// A frame with a textured patch at `at` over a faint, unique noise floor.
    fn scene(at: (i32, i32), copies: &[(i32, i32)]) -> Frame {
        let mut data = vec![0u8; (W * H * 4) as usize];
        let mut seed = 0x9e37_79b9u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 27) as u8 % 5
        };
        for px in data.as_chunks_mut::<4>().0 {
            let v = 88 + next();
            px[..3].copy_from_slice(&[v, v, v]);
            px[3] = 255;
        }
        for (dx, dy) in std::iter::once((0, 0)).chain(copies.iter().copied()) {
            for y in 0..28i32 {
                for x in 0..36i32 {
                    let v = if (12..18).contains(&x) || (10..14).contains(&y) {
                        (200 - (x * 3 + y * 2)) as u8
                    } else if (x / 6 + y / 6) % 2 == 0 {
                        235
                    } else {
                        25
                    };
                    let i =
                        (((at.1 + dy + y) as usize) * W as usize + (at.0 + dx + x) as usize) * 4;
                    data[i..i + 3].copy_from_slice(&[v, v, v]);
                }
            }
        }
        Frame::new(W, H, data, 1).unwrap()
    }

    #[test]
    fn a_template_is_found_where_it_is_and_where_it_moved_to() {
        let frame = scene(PATCH, &[]);
        let target = Point::new(PATCH.0 + 18, PATCH.1 + 14);
        let t = Template::cut(&frame, target).unwrap();
        assert_eq!(t.size(), (41, 41));
        let same = t.locate(&frame, target, SEARCH_RADIUS).unwrap();
        assert_eq!(same.at, target);
        assert!(same.score > 0.999, "{}", same.score);
        let moved = scene((PATCH.0 + 9, PATCH.1 - 6), &[]);
        let found = t.locate(&moved, target, SEARCH_RADIUS).unwrap();
        assert_eq!(found.at, Point::new(target.x + 9, target.y - 6));
        assert!(found.score > 0.999, "{}", found.score);
        // A tiny shift, well inside the search window.
        let nudged = scene((PATCH.0 + 2, PATCH.1 + 3), &[]);
        assert_eq!(
            t.locate(&nudged, target, SEARCH_RADIUS).unwrap().at,
            Point::new(target.x + 2, target.y + 3)
        );
    }

    #[test]
    fn a_target_out_of_reach_or_gone_is_lost() {
        let frame = scene(PATCH, &[]);
        let target = Point::new(PATCH.0 + 18, PATCH.1 + 14);
        let t = Template::cut(&frame, target).unwrap();
        let far = scene((PATCH.0 + 60, PATCH.1), &[]);
        assert!(t.locate(&far, target, SEARCH_RADIUS).is_none());
        let gone = Frame::blank(W, H, [90, 90, 90], 2);
        assert!(t.locate(&gone, target, SEARCH_RADIUS).is_none());
        let resized = Frame::blank(W + 1, H, [90, 90, 90], 3);
        assert!(t.locate(&resized, target, SEARCH_RADIUS).is_none());
    }

    /// Vertical bars with a period the search window can hold twice.
    fn bars(period: i32) -> Frame {
        let mut data = vec![0u8; (W * H * 4) as usize];
        for y in 0..H as usize {
            for x in 0..W as usize {
                let v = if (x as i32 % period) < period / 2 {
                    235
                } else {
                    30
                };
                let i = (y * W as usize + x) * 4;
                data[i..i + 3].copy_from_slice(&[v, v, v]);
                data[i + 3] = 255;
            }
        }
        Frame::new(W, H, data, 1).unwrap()
    }

    #[test]
    fn two_look_alike_targets_are_not_guessed_between() {
        // Bars every 24 px: the template fits exactly as well one bar to the right.
        let frame = bars(24);
        let target = Point::new(100, 100);
        let t = Template::cut(&frame, target).unwrap();
        assert!(t.locate(&frame, target, SEARCH_RADIUS).is_none());
        // A copy outside the search window is no competition.
        let distant = scene(PATCH, &[(60, 0)]);
        let t = Template::cut(&scene(PATCH, &[]), target).unwrap();
        assert_eq!(
            t.locate(&distant, target, SEARCH_RADIUS).unwrap().at,
            target
        );
    }

    #[test]
    fn flat_pixels_have_no_look_and_cannot_be_cut() {
        let frame = Frame::blank(64, 64, [120, 120, 120], 1);
        assert!(Template::cut(&frame, Point::new(30, 30)).is_none());
        let mut stripes = Frame::blank(64, 64, [0, 0, 0], 2);
        for x in (0..64).step_by(8) {
            stripes.fill(Rect::new(x, 0, 4, 64), [255, 255, 255]);
        }
        stripes.masks.clear();
        let t = Template::cut(&stripes, Point::new(30, 30)).unwrap();
        let moved = Frame::blank(64, 64, [0, 0, 0], 3);
        assert!(
            t.locate(&moved, Point::new(30, 30), SEARCH_RADIUS)
                .is_none()
        );
    }

    #[test]
    fn a_target_at_the_edge_gets_a_smaller_template() {
        let frame = scene((2, 2), &[]);
        let target = Point::new(20, 20);
        let t = Template::cut(&frame, target).unwrap();
        assert_eq!(t.size(), (41, 41));
        assert!(Template::cut(&frame, Point::new(-1, 5)).is_none());
        assert!(Template::cut(&frame, Point::new(W as i32, 5)).is_none());
        let corner = Template::cut(&frame, Point::new(1, 1)).unwrap();
        assert_eq!(corner.size(), (22, 22));
        assert_eq!(
            corner
                .locate(&frame, Point::new(1, 1), SEARCH_RADIUS)
                .unwrap()
                .at,
            Point::new(1, 1)
        );
    }
}
