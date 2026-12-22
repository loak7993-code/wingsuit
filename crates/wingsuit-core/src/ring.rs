//! The frame ring: the last few private frames, each with a cheap map of
//! what changed, fed continuously by a pump so that the newest frame is
//! already masked and cropped when the planner or the executor asks.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::frame::{Frame, Rect};
use crate::platform::{Platform, PlatformError};
use crate::policy::Pacing;
use crate::privacy::{self, Privacy, PrivateFrame};

/// Side of one tile of the change map, in capture pixels.
const TILE: i32 = 16;
/// How long a frame may go without a successor before the screen counts as still.
const QUIET: Duration = Duration::from_millis(60);
/// Tiles whose mean brightness moved less than this did not change.
const TILE_TOLERANCE: i16 = 10;
/// Fewer tiles changed than this between two frames and they count as the same picture.
const SAME: f32 = 0.01;
/// How long the pump waits for a frame before it looks again.
const POLL: Duration = Duration::from_millis(250);
/// Frames kept in the ring at once.
const RING_FRAMES: usize = 4;

/// One private frame in the ring, with its change map.
pub struct Entry {
    frame: PrivateFrame,
    seq: u64,
    tiles: Tiles,
    pushed_at: Instant,
}

impl Entry {
    pub fn frame(&self) -> &PrivateFrame {
        &self.frame
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn pushed_at(&self) -> Instant {
        self.pushed_at
    }

    /// The fraction of tiles, all of them or those inside `region` (frame
    /// pixels), whose brightness differs between this entry and another one.
    pub fn change_from(&self, other: &Entry, region: Option<Rect>) -> f32 {
        self.tiles.diff(&other.tiles, region)
    }
}

/// Mean brightness per tile. Enough to see a menu open or a page load, and
/// blind to a blinking caret.
struct Tiles {
    cols: usize,
    rows: usize,
    means: Vec<u8>,
}

impl Tiles {
    fn of(frame: &Frame) -> Tiles {
        let w = frame.width as i32;
        let h = frame.height as i32;
        let cols = ((w + TILE - 1) / TILE).max(1) as usize;
        let rows = ((h + TILE - 1) / TILE).max(1) as usize;
        let mut means = Vec::with_capacity(cols * rows);
        let fw = frame.width as usize;
        for row in 0..rows {
            for col in 0..cols {
                let x0 = (col as i32 * TILE).min(w);
                let y0 = (row as i32 * TILE).min(h);
                let x1 = (x0 + TILE).min(w);
                let y1 = (y0 + TILE).min(h);
                let (mut sum, mut n) = (0u32, 0u32);
                let mut y = y0;
                while y < y1 {
                    let mut x = x0;
                    while x < x1 {
                        let i = (y as usize * fw + x as usize) * 4;
                        let d = &frame.data[i..i + 3];
                        sum += u32::from(d[0]) * 54 + u32::from(d[1]) * 183 + u32::from(d[2]) * 19;
                        n += 1;
                        x += 2;
                    }
                    y += 2;
                }
                means.push((sum / (256 * n.max(1))) as u8);
            }
        }
        Tiles { cols, rows, means }
    }

    fn diff(&self, other: &Tiles, region: Option<Rect>) -> f32 {
        if self.cols != other.cols || self.rows != other.rows {
            return 1.0;
        }
        let (col0, row0, col1, row1) = match region {
            None => (0, 0, self.cols, self.rows),
            Some(r) => {
                let c0 = (r.x.max(0) / TILE) as usize;
                let r0 = (r.y.max(0) / TILE) as usize;
                let c1 = (r.right().max(0) as usize).div_ceil(TILE as usize);
                let r1 = (r.bottom().max(0) as usize).div_ceil(TILE as usize);
                (
                    c0.min(self.cols),
                    r0.min(self.rows),
                    c1.min(self.cols),
                    r1.min(self.rows),
                )
            }
        };
        let (mut seen, mut changed) = (0u32, 0u32);
        for row in row0..row1 {
            for col in col0..col1 {
                let a = i16::from(self.means[row * self.cols + col]);
                let b = i16::from(other.means[row * other.cols + col]);
                seen += 1;
                if (a - b).unsigned_abs() > TILE_TOLERANCE as u16 {
                    changed += 1;
                }
            }
        }
        if seen == 0 {
            0.0
        } else {
            changed as f32 / seen as f32
        }
    }
}

/// What the screen settled on after an action.
pub struct Settled {
    /// The last frame of the settle, the one the next action is checked against.
    pub last: Arc<Entry>,
    /// How much of the window changed between the frame before the action and `last`.
    pub changed: f32,
}

struct State {
    entries: VecDeque<Arc<Entry>>,
    seq: u64,
}

/// The last few private frames. Cheap to share; the pump pushes, everyone
/// else reads or waits.
pub struct FrameRing {
    state: Mutex<State>,
    notify: Notify,
    /// How many frames stay in memory. The planner's own frame is held apart from these.
    capacity: usize,
}

impl FrameRing {
    pub fn new(capacity: usize) -> Arc<Self> {
        Arc::new(FrameRing {
            state: Mutex::new(State {
                entries: VecDeque::new(),
                seq: 0,
            }),
            notify: Notify::new(),
            capacity: capacity.max(2),
        })
    }

    /// Adds the newest private frame. Only the pump calls this.
    pub fn push(&self, frame: PrivateFrame) -> Arc<Entry> {
        let entry = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.seq += 1;
            let tiles = Tiles::of(frame.frame());
            let entry = Arc::new(Entry {
                frame,
                seq: state.seq,
                tiles,
                pushed_at: Instant::now(),
            });
            state.entries.push_back(Arc::clone(&entry));
            while state.entries.len() > self.capacity {
                state.entries.pop_front();
            }
            entry
        };
        self.notify.notify_waiters();
        entry
    }

    pub fn latest(&self) -> Option<Arc<Entry>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .back()
            .cloned()
    }

    pub fn get(&self, seq: u64) -> Option<Arc<Entry>> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .iter()
            .find(|e| e.seq == seq)
            .cloned()
    }

    /// Waits for an entry newer than `seq`.
    pub async fn wait_after(
        &self,
        seq: u64,
        timeout: Duration,
    ) -> Result<Arc<Entry>, PlatformError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            if let Some(entry) = self.latest().filter(|e| e.seq > seq) {
                return Ok(entry);
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(PlatformError::FrameTimeout);
            }
            let _ = tokio::time::timeout_at(deadline, notified).await;
        }
    }

    /// Waits for the screen to stop changing after `after` was pushed, within
    /// the speed's settle limits. Two like frames in a row, or a quiet gap,
    /// mean it stopped. The settle never lasts past `settle_timeout` and
    /// never returns before `settle_min`.
    pub async fn settle(&self, after: Arc<Entry>, pacing: &Pacing) -> Settled {
        let started = Instant::now();
        let deadline = tokio::time::Instant::now() + pacing.settle_timeout;
        let mut last = Arc::clone(&after);
        let mut alike = 0u32;
        loop {
            let elapsed = started.elapsed();
            if elapsed >= pacing.settle_timeout {
                break;
            }
            if alike >= 2 && elapsed >= pacing.settle_min {
                break;
            }
            let until_deadline = deadline.saturating_duration_since(tokio::time::Instant::now());
            if until_deadline.is_zero() {
                break;
            }
            match self.wait_after(last.seq, QUIET.min(until_deadline)).await {
                Ok(next) => {
                    if next.change_from(&last, None) < SAME {
                        alike += 1;
                    } else {
                        alike = 0;
                    }
                    last = next;
                }
                Err(_) => {
                    // Nothing arrived for a whole quiet gap. Before the minimum
                    // settle time that only means the clock has to run.
                    let rest = pacing
                        .settle_min
                        .saturating_sub(elapsed)
                        .min(until_deadline);
                    if !rest.is_zero() {
                        tokio::time::sleep(rest).await;
                    }
                    break;
                }
            }
        }
        let changed = last.change_from(&after, None);
        Settled { last, changed }
    }
}

/// The pump and its ring: keeps the ring holding the newest private frame.
pub struct FrameStream {
    ring: Arc<FrameRing>,
    wake: Arc<Notify>,
    task: JoinHandle<()>,
}

impl FrameStream {
    /// Starts transforming frames in the background, at most `max_fps` per second.
    pub fn start(platform: Arc<dyn Platform>, privacy: Privacy, max_fps: u32) -> Self {
        let ring = FrameRing::new(RING_FRAMES);
        let wake = Arc::new(Notify::new());
        let task = tokio::spawn(pump(
            platform,
            Arc::clone(&ring),
            privacy,
            max_fps,
            Arc::clone(&wake),
        ));
        FrameStream { ring, wake, task }
    }

    pub fn ring(&self) -> &Arc<FrameRing> {
        &self.ring
    }

    /// Asks for the newest captured frame to be transformed again now: focus
    /// moved to another window, or it moved, on a screen that is not changing.
    pub fn refresh(&self) {
        self.wake.notify_one();
    }

    pub fn is_running(&self) -> bool {
        !self.task.is_finished()
    }
}

impl Drop for FrameStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn pump(
    platform: Arc<dyn Platform>,
    ring: Arc<FrameRing>,
    privacy: Privacy,
    max_fps: u32,
    wake: Arc<Notify>,
) {
    let min_interval = Duration::from_millis((1000 / max_fps.max(1)) as u64);
    let mut source = 0u64;
    let mut last_push = None::<Instant>;
    loop {
        let frame = tokio::select! {
            _ = wake.notified() => platform.latest_frame().await.ok(),
            frame = platform.frame_after(source, POLL) => frame.ok(),
        };
        let Some(frame) = frame else {
            // A platform that answers a timeout at once would spin without this.
            tokio::time::sleep(Duration::from_millis(5)).await;
            continue;
        };
        if let Some(last) = last_push
            && let Some(rest) = min_interval.checked_sub(last.elapsed())
            && !rest.is_zero()
        {
            tokio::time::sleep(rest).await;
        }
        // Whatever came in while the pump waited is newer still.
        let frame = platform.latest_frame().await.ok().unwrap_or(frame);
        let window = platform.focused_window().await.unwrap_or_default();
        let occluders = if privacy.mask_other_windows {
            platform.occluding_windows().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let view = privacy::prepare(
            &frame,
            &window,
            &occluders,
            privacy,
            platform.logical_size(),
        );
        ring.push(view);
        source = frame.seq;
        last_push = Some(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::Action;
    use crate::frame::{Point, ViewGeom, WindowInfo};
    use crate::platform::FakePlatform;
    use crate::policy::Speed;
    use crate::privacy;

    fn blank(seq: u64, rgb: [u8; 3]) -> PrivateFrame {
        privacy::prepare(
            &Frame::blank(200, 150, rgb, seq),
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        )
    }

    #[tokio::test]
    async fn the_ring_keeps_the_last_frames_and_numbers_them() {
        let ring = FrameRing::new(3);
        assert!(ring.latest().is_none());
        let a = ring.push(blank(10, [0, 0, 0]));
        let _b = ring.push(blank(11, [0, 0, 0]));
        let _c = ring.push(blank(12, [0, 0, 0]));
        let d = ring.push(blank(13, [0, 0, 0]));
        assert_eq!((a.seq(), d.seq()), (1, 4));
        assert_eq!(ring.latest().unwrap().seq(), 4);
        assert!(ring.get(1).is_none(), "the oldest fell off");
        assert!(ring.get(2).is_some());
        assert!(matches!(
            ring.wait_after(4, Duration::from_millis(10)).await,
            Err(PlatformError::FrameTimeout)
        ));
        assert_eq!(
            ring.wait_after(3, Duration::from_millis(10))
                .await
                .unwrap()
                .seq(),
            4
        );
        let s2 = Arc::clone(&ring);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            s2.push(blank(14, [0, 0, 0]));
        });
        assert_eq!(
            ring.wait_after(4, Duration::from_secs(2))
                .await
                .unwrap()
                .seq(),
            5
        );
    }

    #[tokio::test]
    async fn the_change_map_sees_a_menu_and_ignores_a_caret() {
        let ring = FrameRing::new(4);
        let base = ring.push(blank(1, [100, 100, 100]));
        let mut caret = Frame::blank(200, 150, [100, 100, 100], 2);
        caret.fill(Rect::new(40, 40, 2, 16), [0, 0, 0]);
        caret.masks.clear();
        let with_caret = ring.push(privacy::prepare(
            &caret,
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        ));
        assert_eq!(with_caret.change_from(&base, None), 0.0);
        let mut menu = Frame::blank(200, 150, [100, 100, 100], 3);
        menu.fill(Rect::new(0, 0, 200, 75), [20, 20, 20]);
        menu.masks.clear();
        let with_menu = ring.push(privacy::prepare(
            &menu,
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        ));
        let half = with_menu.change_from(&base, None);
        assert!(half > 0.45 && half < 0.55, "{half}");
        assert_eq!(
            with_menu.change_from(&base, Some(Rect::new(0, 0, 200, 75))),
            1.0
        );
        assert_eq!(
            with_menu.change_from(&base, Some(Rect::new(0, 80, 200, 70))),
            0.0
        );
        assert_eq!(base.change_from(&with_menu, None), half, "symmetric");
        let other_size = ring.push(privacy::prepare(
            &Frame::blank(100, 75, [100, 100, 100], 4),
            &WindowInfo::unknown(),
            &[],
            Privacy::ACTIVE_WINDOW,
            None,
        ));
        assert_eq!(other_size.change_from(&base, None), 1.0);
    }

    #[tokio::test]
    async fn settle_waits_for_the_screen_to_stop_within_the_speeds_limits() {
        let pacing = Speed::Fast.pacing();
        let platform = FakePlatform::new(200, 150);
        let stream = FrameStream::start(Arc::new(platform.clone()), Privacy::ACTIVE_WINDOW, 120);
        let ring = stream.ring();
        let before = ring.wait_after(0, Duration::from_secs(2)).await.unwrap();
        platform
            .perform(&Action::click(20, 20), &ViewGeom::IDENTITY)
            .await
            .unwrap();
        let started = Instant::now();
        let settled = ring.settle(Arc::clone(&before), &pacing).await;
        let took = started.elapsed();
        assert!(took >= pacing.settle_min, "{took:?}");
        assert!(took < pacing.settle_timeout, "{took:?}");
        assert!(
            settled.last.seq() > before.seq(),
            "the frame after the click arrived"
        );
        // The fake paints a 5 px dot: real, but beneath the change map's resolution.
        assert_eq!(settled.changed, 0.0);
        // A still screen settles on the quiet gap alone.
        let again = ring.settle(Arc::clone(&settled.last), &pacing).await;
        assert_eq!(again.changed, 0.0);
        // A whole new page is noticed, and settles too.
        platform.poke_screen([200, 10, 10]);
        let big = ring.settle(Arc::clone(&again.last), &pacing).await;
        assert!((big.changed - 1.0).abs() < 0.05, "{}", big.changed);
        assert!(started.elapsed() < 4 * pacing.settle_timeout);
        drop(stream);
    }

    #[tokio::test]
    async fn the_pump_keeps_the_newest_private_frame_ready_and_rate_limits_itself() {
        let platform = FakePlatform::new(200, 150).set_logical_size(200, 150);
        platform.set_window(WindowInfo {
            app_id: Some("editor".into()),
            class: None,
            title: None,
            pid: None,
            geometry: Some(Rect::new(20, 10, 120, 90)),
        });
        // Another window over the right part of the editor: it must never be seen.
        platform.set_other_windows(vec![(WindowInfo::unknown(), Rect::new(80, 0, 60, 150))]);
        let stream = FrameStream::start(Arc::new(platform.clone()), Privacy::ACTIVE_WINDOW, 50);
        let ring = stream.ring();
        let first = ring.wait_after(0, Duration::from_secs(2)).await.unwrap();
        assert_eq!(first.frame().capture_rect(), Rect::new(20, 10, 120, 90));
        assert_eq!(first.frame().window().app_id.as_deref(), Some("editor"));
        for (x, y) in [(60, 40), (119, 89), (100, 0)] {
            assert_eq!(
                first.frame().frame().pixel(x, y),
                Some([0, 0, 0]),
                "the other window at ({x}, {y})"
            );
        }
        assert_eq!(first.frame().frame().pixel(59, 40), Some([30, 30, 36]));
        assert_eq!(first.frame().frame().pixel(0, 0), Some([30, 30, 36]));

        platform.poke_screen([200, 10, 10]);
        let second = ring
            .wait_after(first.seq(), Duration::from_secs(2))
            .await
            .unwrap();
        // The half the other window covers is black in both frames.
        assert!((second.change_from(&first, None) - 0.5).abs() < 0.05);
        platform.poke_screen([10, 200, 10]);
        let third = ring
            .wait_after(second.seq(), Duration::from_secs(2))
            .await
            .unwrap();
        assert!(
            third.pushed_at() - second.pushed_at() >= Duration::from_millis(18),
            "at most 50 frames a second"
        );
        assert!(stream.is_running());

        // Focus moved to another window on a still screen: the view follows on request.
        platform.set_window(WindowInfo {
            app_id: Some("browser".into()),
            class: None,
            title: None,
            pid: None,
            geometry: Some(Rect::new(0, 0, 100, 50)),
        });
        stream.refresh();
        let fourth = ring
            .wait_after(third.seq(), Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(fourth.frame().capture_rect(), Rect::new(0, 0, 100, 50));
        assert_eq!(fourth.frame().window().app_id.as_deref(), Some("browser"));
        drop(stream);

        // Nothing downstream can reach an unmasked pixel: not through the
        // ring, not through a template cut from a ring frame.
        let stream2 = FrameStream::start(Arc::new(platform.clone()), Privacy::ACTIVE_WINDOW, 50);
        let entry = stream2
            .ring()
            .wait_after(0, Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(entry.frame().window().app_id.as_deref(), Some("browser"));
        let f = entry.frame().frame();
        assert_eq!((f.width, f.height), (100, 50));
        for y in 0..f.height as i32 {
            for x in 0..f.width as i32 {
                let want = if x >= 80 { [0, 0, 0] } else { [10, 200, 10] };
                assert_eq!(f.pixel(x, y), Some(want), "pixel ({x}, {y})");
            }
        }
        assert_eq!(entry.frame().origin(), Point::new(0, 0));
    }
}
