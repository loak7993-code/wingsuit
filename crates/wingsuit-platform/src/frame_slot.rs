//! The newest frame from the capture stream, shared between the PipeWire
//! thread and the async agent loop.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use wingsuit_core::frame::Frame;
use wingsuit_core::platform::PlatformError;

#[derive(Default)]
pub struct FrameSlot {
    frame: Mutex<Option<Frame>>,
    notify: tokio::sync::Notify,
    pushes: AtomicU64,
}

impl FrameSlot {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(FrameSlot::default())
    }

    /// Called from the capture thread with a freshly copied frame.
    pub fn push(&self, frame: Frame) {
        *self.frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
        self.pushes.fetch_add(1, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn latest(&self) -> Option<Frame> {
        self.frame.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn seq(&self) -> Option<u64> {
        self.latest().map(|f| f.seq)
    }

    pub fn frames_received(&self) -> u64 {
        self.pushes.load(Ordering::Relaxed)
    }

    /// Waits for a frame newer than 'seq'.
    pub async fn wait_after(&self, seq: u64, timeout: Duration) -> Result<Frame, PlatformError> {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            if let Some(frame) = self.latest()
                && frame.seq > seq
            {
                return Ok(frame);
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(PlatformError::FrameTimeout);
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                if let Some(frame) = self.latest().filter(|f| f.seq > seq) {
                    return Ok(frame);
                }
                return Err(PlatformError::FrameTimeout);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn waiters_wake_on_new_frames_and_time_out_otherwise() {
        let slot = FrameSlot::new();
        assert!(matches!(
            slot.wait_after(0, Duration::from_millis(20)).await,
            Err(PlatformError::FrameTimeout)
        ));
        slot.push(Frame::blank(2, 2, [0, 0, 0], 1));
        assert_eq!(
            slot.wait_after(0, Duration::from_millis(20))
                .await
                .unwrap()
                .seq,
            1
        );
        assert!(matches!(
            slot.wait_after(1, Duration::from_millis(20)).await,
            Err(PlatformError::FrameTimeout)
        ));
        let s2 = slot.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            s2.push(Frame::blank(2, 2, [1, 1, 1], 2));
        });
        assert_eq!(
            slot.wait_after(1, Duration::from_secs(2))
                .await
                .unwrap()
                .seq,
            2
        );
    }
}
