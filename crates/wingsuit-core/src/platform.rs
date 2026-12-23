//! The platform interface the agent loop drives, plus an in-memory fake used by
//! tests and the offline demo.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use crate::action::{Action, MouseButton};
use crate::frame::{Frame, Point, Rect, ViewGeom, WindowInfo};
use crate::ui::{ConfirmCard, ConfirmOption, OverlayView};

/// What a platform can tell the agent about the desktop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Caps {
    pub knows_focus: bool,
    pub knows_windows: bool,
    pub knows_cursor: bool,
    pub clickable_overlay: bool,
}

/// Things the operator did outside the agent loop, relayed by the platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformEvent {
    Stop,
    TogglePause,
    OverlayFailed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("{0} is not available on this desktop")]
    Unavailable(&'static str),
    #[error("timed out waiting for a new frame")]
    FrameTimeout,
    #[error("{0}")]
    Failed(String),
}

/// A flag the executor raises when a plan must stop while an input is only
/// partly done, such as a drag. The platform checks it between the parts.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl CancelFlag {
    pub fn set(&self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// How a partly cancellable input ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Injected,
    /// Stopped part way and undone as far as the platform can.
    Cancelled,
}

/// A desktop the agent can see and operate.
#[async_trait]
pub trait Platform: Send + Sync {
    fn caps(&self) -> Caps;

    /// Logical size of the captured output, when known. Used to map window geometry onto pixels.
    fn logical_size(&self) -> Option<(u32, u32)> {
        None
    }

    /// The newest frame, however old.
    async fn latest_frame(&self) -> Result<Frame, PlatformError>;

    /// Waits for a frame newer than 'seq'. Returns [PlatformError::FrameTimeout] if none arrives.
    async fn frame_after(&self, seq: u64, timeout: Duration) -> Result<Frame, PlatformError>;

    /// The focused window, or an unknown window when the platform cannot tell.
    async fn focused_window(&self) -> Result<WindowInfo, PlatformError>;

    /// Rectangles (capture pixels) of windows other than the focused one, for masking.
    async fn occluding_windows(&self) -> Result<Vec<Rect>, PlatformError>;

    /// Pointer position in capture pixels, when the platform can tell.
    async fn pointer_position(&self) -> Result<Option<Point>, PlatformError>;

    /// Injects one input. Coordinates in the action are in the model image's space.
    async fn perform(&self, action: &Action, geom: &ViewGeom) -> Result<(), PlatformError>;

    /// Replaces what the overlay shows.
    async fn show(&self, view: &OverlayView) -> Result<(), PlatformError>;

    /// Shows a card and waits for the operator's choice.
    async fn confirm(&self, card: &ConfirmCard) -> Result<ConfirmOption, PlatformError>;

    /// True while one of wingsuit's own windows is on screen. They step aside
    /// when a task starts; the first look waits for that.
    async fn own_windows_visible(&self) -> bool {
        false
    }

    /// Answers a pending [Self::confirm] from somewhere other than the overlay,
    /// such as the chat window. Returns false when no decision is waiting.
    fn answer(&self, _choice: ConfirmOption) -> bool {
        false
    }

    /// The overlay as last shown, for status reporting.
    fn last_view(&self) -> OverlayView {
        OverlayView::idle()
    }

    /// Button presses on the overlay since the last call.
    fn poll_events(&self) -> Vec<PlatformEvent> {
        Vec::new()
    }

    /// Injects one input, checking \`cancel\` between the parts of an input
    /// that has parts (a drag). The default runs the action whole, as
    /// [Self::perform] does, and never reports a cancellation.
    async fn perform_cancellable(
        &self,
        action: &Action,
        geom: &ViewGeom,
        _cancel: &CancelFlag,
    ) -> Result<Outcome, PlatformError> {
        self.perform(action, geom).await.map(|_| Outcome::Injected)
    }
}

struct FakeState {
    frame: Frame,
    seq: u64,
    actions: Vec<Action>,
    window: WindowInfo,
    others: Vec<(WindowInfo, Rect)>,
    pointer: Option<Point>,
    answers: VecDeque<ConfirmOption>,
    cards: Vec<ConfirmCard>,
    views: Vec<OverlayView>,
    fail_perform: bool,
    focus_polls: VecDeque<WindowInfo>,
    logical: Option<(u32, u32)>,
    confirm_delay: Duration,
    /// When set, a drag is injected in this many steps with a pause between
    /// them, as a real platform does, so a cancellation can land part way.
    drag_steps: Option<(u32, Duration)>,
    /// Drags that were cancelled part way, with the pointer put back where they began.
    cancelled_drags: u32,
    /// Marks on the screen that are not clicks: rectangles the test painted.
    marks: Vec<(Rect, [u8; 3])>,
    /// A field that takes focus when clicked inside it, repainted as an app
    /// would highlight it.
    focus_field: Option<(Rect, [u8; 3])>,
}

/// An in-memory desktop. Actions mark the frame so the loop observes "change",
/// confirmations come from a script, and everything the agent did is recorded.
#[derive(Clone)]
pub struct FakePlatform {
    state: Arc<Mutex<FakeState>>,
}

impl FakePlatform {
    pub fn new(width: u32, height: u32) -> Self {
        Self::with_frame(Frame::blank(width, height, [30, 30, 36], 1))
    }

    pub fn with_frame(frame: Frame) -> Self {
        Self {
            state: Arc::new(Mutex::new(FakeState {
                frame,
                seq: 1,
                actions: Vec::new(),
                window: WindowInfo::unknown(),
                others: Vec::new(),
                pointer: None,
                answers: VecDeque::new(),
                cards: Vec::new(),
                views: Vec::new(),
                fail_perform: false,
                focus_polls: VecDeque::new(),
                logical: None,
                confirm_delay: Duration::ZERO,
                drag_steps: None,
                cancelled_drags: 0,
                marks: Vec::new(),
                focus_field: None,
            })),
        }
    }

    pub fn set_window(&self, window: WindowInfo) -> &Self {
        self.lock().window = window;
        self
    }

    pub fn set_other_windows(&self, windows: Vec<(WindowInfo, Rect)>) -> &Self {
        self.lock().others = windows;
        self
    }

    /// Logical output size, as a Wayland output would report it.
    pub fn set_logical_size(self, w: u32, h: u32) -> Self {
        self.lock().logical = Some((w, h));
        self
    }

    /// Queues what the operator answers to the next confirmation card.
    pub fn answer(self, choice: ConfirmOption) -> Self {
        self.lock().answers.push_back(choice);
        self
    }

    /// Moves the pointer as if the operator had touched the mouse.
    pub fn touch_pointer(&self, p: Point) -> &Self {
        self.lock().pointer = Some(p);
        self
    }

    /// How long a confirmation card stays up before the scripted answer arrives.
    pub fn confirm_delay(self, delay: Duration) -> Self {
        self.lock().confirm_delay = delay;
        self
    }

    pub fn fail_perform(&self) -> &Self {
        self.lock().fail_perform = true;
        self
    }

    /// Window the next focus poll should report.
    pub fn then_focus(&self, window: WindowInfo) -> &Self {
        self.lock().focus_polls.push_back(window);
        self
    }

    /// Replaces the screen, as if the user or an app had changed it.
    pub fn poke_screen(&self, rgb: [u8; 3]) -> &Self {
        let mut st = self.lock();
        st.seq += 1;
        let mut f = Frame::blank(st.frame.width, st.frame.height, rgb, st.seq);
        f.captured = st.frame.captured;
        st.frame = f;
        self
    }

    /// Makes clicks inside `rect` repaint it, as a text field takes focus.
    pub fn focus_field(self, rect: Rect, rgb: [u8; 3]) -> Self {
        self.lock().focus_field = Some((rect, rgb));
        self
    }

    /// A drag takes `steps` moves with a pause between them.
    pub fn drag_steps(self, steps: u32, pause: Duration) -> Self {
        self.lock().drag_steps = Some((steps, pause));
        self
    }

    /// How many drags were cancelled part way.
    pub fn cancelled_drags(&self) -> u32 {
        self.lock().cancelled_drags
    }

    /// Paints a rectangle on the screen, as an app would draw a control.
    pub fn draw(&self, rect: Rect, rgb: [u8; 3]) -> &Self {
        let mut st = self.lock();
        st.seq += 1;
        let mut frame = st.frame.clone();
        frame.seq = st.seq;
        frame.fill(rect, rgb);
        frame.masks.clear();
        st.frame = frame;
        st.marks.push((rect, rgb));
        self
    }

    /// Erases a rectangle painted with [Self::draw], back to the background.
    pub fn erase(&self, rect: Rect) -> &Self {
        let mut st = self.lock();
        st.seq += 1;
        let mut frame = st.frame.clone();
        frame.seq = st.seq;
        frame.fill(rect, [30, 30, 36]);
        frame.masks.clear();
        st.frame = frame;
        self
    }

    /// A distinctive, non-repeating texture for the rectangle, so a template
    /// cut from it matches in one place only.
    pub fn draw_texture(&self, rect: Rect) -> &Self {
        let mut st = self.lock();
        st.seq += 1;
        let mut frame = st.frame.clone();
        frame.seq = st.seq;
        let mut seed = 0x2545_F491u32;
        for y in rect.y..rect.bottom() {
            for x in rect.x..rect.right() {
                if x < 0 || y < 0 || x >= frame.width as i32 || y >= frame.height as i32 {
                    continue;
                }
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let v = 60 + (seed >> 24) as u8 % 3 * 75;
                let i = (y as usize * frame.width as usize + x as usize) * 4;
                let data = Arc::make_mut(&mut frame.data);
                data[i..i + 3].copy_from_slice(&[v, v, v]);
            }
        }
        frame.masks.clear();
        st.frame = frame;
        self
    }

    /// Where the pointer is now, without waiting.
    pub fn pointer_now(&self) -> Option<Point> {
        self.lock().pointer
    }

    pub fn actions(&self) -> Vec<Action> {
        self.lock().actions.clone()
    }

    pub fn cards(&self) -> Vec<ConfirmCard> {
        self.lock().cards.clone()
    }

    pub fn views(&self) -> Vec<OverlayView> {
        self.lock().views.clone()
    }

    pub fn last_view(&self) -> OverlayView {
        self.lock()
            .views
            .last()
            .cloned()
            .unwrap_or_else(OverlayView::idle)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn paint(frame: &mut Frame, p: Point, color: [u8; 3]) {
    for dy in -2..=2 {
        for dx in -2..=2 {
            let x = p.x + dx;
            let y = p.y + dy;
            if x >= 0 && y >= 0 && (x as u32) < frame.width && (y as u32) < frame.height {
                let i = (y as usize * frame.width as usize + x as usize) * 4;
                let d = Arc::make_mut(&mut frame.data);
                d[i..i + 3].copy_from_slice(&color);
            }
        }
    }
}

#[async_trait]
impl Platform for FakePlatform {
    fn caps(&self) -> Caps {
        Caps {
            knows_focus: true,
            knows_windows: true,
            knows_cursor: true,
            clickable_overlay: true,
        }
    }

    fn logical_size(&self) -> Option<(u32, u32)> {
        self.lock().logical
    }

    async fn latest_frame(&self) -> Result<Frame, PlatformError> {
        Ok(self.lock().frame.clone())
    }

    async fn frame_after(&self, seq: u64, _timeout: Duration) -> Result<Frame, PlatformError> {
        let st = self.lock();
        if st.frame.seq > seq {
            Ok(st.frame.clone())
        } else {
            Err(PlatformError::FrameTimeout)
        }
    }

    async fn focused_window(&self) -> Result<WindowInfo, PlatformError> {
        let mut st = self.lock();
        if let Some(w) = st.focus_polls.pop_front() {
            st.window = w;
        }
        Ok(st.window.clone())
    }

    async fn occluding_windows(&self) -> Result<Vec<Rect>, PlatformError> {
        let st = self.lock();
        let active = st.window.geometry.unwrap_or_default();
        Ok(st
            .others
            .iter()
            .filter(|(_, r)| *r != active)
            .map(|(_, r)| *r)
            .collect())
    }

    async fn pointer_position(&self) -> Result<Option<Point>, PlatformError> {
        Ok(self.lock().pointer)
    }

    async fn perform(&self, action: &Action, geom: &ViewGeom) -> Result<(), PlatformError> {
        let mut st = self.lock();
        if st.fail_perform {
            st.fail_perform = false;
            return Err(PlatformError::Failed("injected failure".into()));
        }
        st.actions.push(action.clone());
        st.seq += 1;
        let mut frame = st.frame.clone();
        frame.seq = st.seq;
        match action {
            Action::Move { x, y } => {
                let p = geom.to_capture(Point::new(*x, *y));
                st.pointer = Some(p);
            }
            Action::Click { x, y, button, .. } => {
                let p = geom.to_capture(Point::new(*x, *y));
                st.pointer = Some(p);
                if let Some((rect, rgb)) = st.focus_field
                    && rect.contains(p)
                {
                    frame.fill(rect, rgb);
                    frame.masks.clear();
                }
                paint(
                    &mut frame,
                    p,
                    match button {
                        MouseButton::Left => [220, 60, 60],
                        MouseButton::Right => [60, 200, 220],
                        MouseButton::Middle => [220, 200, 60],
                    },
                );
            }
            Action::DoubleClick { x, y, .. } => {
                let p = geom.to_capture(Point::new(*x, *y));
                st.pointer = Some(p);
                paint(&mut frame, p, [240, 120, 60]);
            }
            Action::Drag { .. } => {}
            Action::Scroll { x, y, .. } | Action::Zoom { x, y, .. } => {
                let p = geom.to_capture(Point::new(*x, *y));
                paint(&mut frame, p, [200, 120, 220]);
            }
            Action::Type { .. } | Action::Key { .. } => {
                paint(&mut frame, Point::new(2, 2), [240, 240, 120])
            }
            _ => {}
        }
        st.frame = frame;
        Ok(())
    }

    async fn perform_cancellable(
        &self,
        action: &Action,
        geom: &ViewGeom,
        cancel: &CancelFlag,
    ) -> Result<Outcome, PlatformError> {
        let (steps, pause) = self.lock().drag_steps.unwrap_or((0, Duration::ZERO));
        let Action::Drag { from, to, .. } = action else {
            return self.perform(action, geom).await.map(|_| Outcome::Injected);
        };
        if steps == 0 {
            return self.perform(action, geom).await.map(|_| Outcome::Injected);
        }
        let (a, b) = (geom.to_capture(*from), geom.to_capture(*to));
        {
            let mut st = self.lock();
            st.seq += 1;
            let mut frame = st.frame.clone();
            frame.seq = st.seq;
            paint(&mut frame, a, [120, 220, 120]);
            st.frame = frame;
            st.pointer = Some(a);
        }
        for i in 1..=steps {
            tokio::time::sleep(pause).await;
            if cancel.is_set() {
                let mut st = self.lock();
                st.cancelled_drags += 1;
                st.pointer = Some(a);
                return Ok(Outcome::Cancelled);
            }
            let t = i as f32 / steps as f32;
            self.lock().pointer = Some(Point::new(
                a.x + ((b.x - a.x) as f32 * t).round() as i32,
                a.y + ((b.y - a.y) as f32 * t).round() as i32,
            ));
        }
        self.perform(action, geom).await.map(|_| Outcome::Injected)
    }

    async fn show(&self, view: &OverlayView) -> Result<(), PlatformError> {
        self.lock().views.push(view.clone());
        Ok(())
    }

    async fn confirm(&self, card: &ConfirmCard) -> Result<ConfirmOption, PlatformError> {
        let (answer, delay) = {
            let mut st = self.lock();
            st.cards.push(card.clone());
            (
                st.answers.pop_front().unwrap_or(ConfirmOption::Deny),
                st.confirm_delay,
            )
        };
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if !card.options.contains(&answer) {
            return Ok(ConfirmOption::Stop);
        }
        Ok(answer)
    }

    fn last_view(&self) -> OverlayView {
        self.last_view()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fake_platform_records_and_paints() {
        let p = FakePlatform::new(64, 48);
        p.perform(&Action::click(10, 12), &ViewGeom::IDENTITY)
            .await
            .unwrap();
        let f = p.latest_frame().await.unwrap();
        assert_eq!(f.pixel(10, 12), Some([220, 60, 60]));
        assert!(
            p.frame_after(f.seq, Duration::ZERO).await.is_err(),
            "no newer frame yet"
        );
        assert_eq!(p.actions().len(), 1);
        assert_eq!(
            p.pointer_position().await.unwrap(),
            Some(Point::new(10, 12))
        );
    }

    #[tokio::test]
    async fn confirmations_follow_the_script() {
        let p = FakePlatform::new(8, 8).answer(ConfirmOption::Approve);
        let card = ConfirmCard::question("hm");
        assert_eq!(
            p.confirm(&card).await.unwrap(),
            ConfirmOption::Stop,
            "Approve is not an option on a question card"
        );
        assert_eq!(p.cards().len(), 1);
    }
}
