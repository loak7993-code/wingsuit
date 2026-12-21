//! Consumes the portal's PipeWire video stream on a dedicated thread and
//! copies every frame into the shared slot as RGBA.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use pipewire as pw;
use pipewire::properties::properties;
use pw::spa;

use crate::frame_slot::FrameSlot;
use wingsuit_core::frame::{Frame, PackOrder};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("could not start the capture stream: {0}")]
    Start(String),
}

struct UserData {
    info: spa::param::video::VideoInfoRaw,
    slot: Arc<FrameSlot>,
    seq: AtomicU64,
    order: PackOrder,
}

/// What the capture thread reports.
pub struct Capture {
    pub slot: Arc<FrameSlot>,
}

impl Capture {
    pub fn frames_received(&self) -> u64 {
        self.slot.frames_received()
    }
}

/// Starts consuming 'node_id' from the PipeWire instance behind 'fd'.
pub fn spawn(fd: OwnedFd, node_id: u32) -> Result<Capture, CaptureError> {
    let slot = FrameSlot::new();
    let thread_slot = Arc::clone(&slot);
    std::thread::Builder::new()
        .name("wingsuit-capture".into())
        .spawn(move || {
            if let Err(e) = run(fd, node_id, thread_slot) {
                tracing::error!(error = %e, "capture thread ended");
            }
        })
        .map_err(|e| CaptureError::Start(e.to_string()))?;
    Ok(Capture { slot })
}

fn order_for(format: spa::param::video::VideoFormat) -> Option<PackOrder> {
    use spa::param::video::VideoFormat as F;
    Some(match format {
        F::BGRx => PackOrder::Bgrx,
        F::RGBx => PackOrder::Rgbx,
        F::BGRA => PackOrder::Bgra,
        F::RGBA => PackOrder::Rgba,
        _ => return None,
    })
}

fn run(fd: OwnedFd, node_id: u32, slot: Arc<FrameSlot>) -> Result<(), pw::Error> {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(pw::init);

    let mainloop = pw::main_loop::MainLoopBox::new(None)?;
    let context = pw::context::ContextBox::new(mainloop.loop_(), None)?;
    let core = context.connect_fd(fd, None)?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "wingsuit-capture",
        properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )?;

    let data = UserData {
        info: Default::default(),
        slot,
        seq: AtomicU64::new(0),
        order: PackOrder::Bgrx,
    };
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(|_, _, old, new| tracing::debug!(?old, ?new, "pipewire stream state"))
        .param_changed(|_, ud, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((media_type, media_subtype)) = spa::param::format_utils::parse_format(param) else { return };
            if media_type != spa::param::format::MediaType::Video || media_subtype != spa::param::format::MediaSubtype::Raw {
                return;
            }
            if ud.info.parse(param).is_err() {
                tracing::warn!("could not parse the negotiated video format");
                return;
            }
            if let Some(order) = order_for(ud.info.format()) {
                ud.order = order;
            } else {
                tracing::warn!(format = ?ud.info.format(), "unsupported pixel format, assuming BGRx");
            }
            tracing::info!(width = ud.info.size().width, height = ud.info.size().height, format = ?ud.info.format(), "capture format negotiated");
        })
        .process(|stream, ud| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            let datas = buffer.datas_mut();
            let Some(data) = datas.first_mut() else { return };
            let (size, stride, offset) = {
                let chunk = data.chunk();
                (chunk.size() as usize, chunk.stride(), chunk.offset() as usize)
            };
            let (w, h) = (ud.info.size().width, ud.info.size().height);
            if size == 0 || w == 0 || h == 0 {
                return;
            }
            let stride = if stride > 0 { stride as usize } else { w as usize * 4 };
            let Some(bytes) = data.data() else { return };
            if offset.saturating_add(size) > bytes.len() {
                return;
            }
            let seq = ud.seq.fetch_add(1, Ordering::Relaxed) + 1;
            match Frame::from_packed(w, h, &bytes[offset..offset + size], stride, ud.order, seq) {
                Ok(frame) => ud.slot.push(frame),
                Err(e) => tracing::debug!(error = %e, "skipped a malformed frame"),
            }
        })
        .register()?;

    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaType,
            Id,
            spa::param::format::MediaType::Video
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::MediaSubtype,
            Id,
            spa::param::format::MediaSubtype::Raw
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::BGRx,
            spa::param::video::VideoFormat::RGBx,
            spa::param::video::VideoFormat::BGRA,
            spa::param::video::VideoFormat::RGBA,
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle {
                width: 1920,
                height: 1080
            },
            spa::utils::Rectangle {
                width: 1,
                height: 1
            },
            spa::utils::Rectangle {
                width: 8192,
                height: 8192
            }
        ),
        // KWin advertises an undefined framerate (0/1) with a maximum, so the range must include 0.
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction {
                num: 1000,
                denom: 1
            }
        ),
    );
    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    let mut params = [spa::pod::Pod::from_bytes(&values).ok_or(pw::Error::CreationFailed)?];

    stream.connect(
        spa::utils::Direction::Input,
        Some(node_id),
        pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
        &mut params,
    )?;
    tracing::info!(node_id, "capture stream connected");
    mainloop.run();
    Ok(())
}
