//! The freedesktop portal session: one RemoteDesktop session that also casts
//! the screen, so capture and input share a single user consent.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use ashpd::desktop::{
    PersistMode, Session,
    remote_desktop::{
        ConnectToEISOptions, DeviceType, RemoteDesktop, SelectDevicesOptions, StartOptions,
    },
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType, Stream},
};
use wingsuit_core::config::CaptureSource;

#[derive(Debug, thiserror::Error)]
pub enum PortalError {
    #[error("portal error: {0}")]
    Ashpd(#[from] ashpd::Error),
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Io(#[from] io::Error),
}

/// Which part of the desktop to share and how to restore the choice.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    pub source: CaptureSource,
    pub restore_token: Option<String>,
    pub token_file: Option<std::path::PathBuf>,
}

/// An open portal session.
pub struct PortalSession {
    pub remote_desktop: RemoteDesktop,
    pub screencast: Screencast,
    pub session: Session<RemoteDesktop>,
    pub stream: Stream,
    pub eis_fd: OwnedFd,
    pub pipewire_fd: OwnedFd,
    pub restore_token: Option<String>,
}

impl PortalSession {
    /// Closes the session so the compositor stops casting.
    pub async fn close(&self) {
        let _ = self.session.close().await;
    }
}

/// Opens the screencast + remote desktop session, prompting the user when needed.
pub async fn start(opts: SessionOptions) -> Result<PortalSession, PortalError> {
    let remote_desktop = RemoteDesktop::new().await?;
    let screencast = Screencast::new().await?;
    let version = remote_desktop.version();
    if version < 2 {
        return Err(PortalError::Unsupported(format!(
            "the desktop portal reports RemoteDesktop version {version}; wingsuit needs version 2 or newer for input injection"
        )));
    }
    let session = remote_desktop.create_session(Default::default()).await?;

    let sources = match opts.source {
        CaptureSource::Monitor => SourceType::MONITOR,
        CaptureSource::Window => SourceType::WINDOW,
    };
    let available = screencast
        .available_source_types()
        .await
        .unwrap_or_default();
    let sources = if available.contains(sources) {
        sources
    } else {
        available
    };
    let cursor = screencast
        .available_cursor_modes()
        .await
        .unwrap_or_default();
    let cursor_mode = if cursor.contains(CursorMode::EMBEDDED) {
        CursorMode::EMBEDDED
    } else {
        CursorMode::HIDDEN
    };
    // Remote desktop sessions carry the persistence on SelectDevices, not SelectSources.
    let select = SelectSourcesOptions::default()
        .set_cursor_mode(cursor_mode)
        .set_sources(sources)
        .set_multiple(false)
        .set_persist_mode(PersistMode::DoNot);
    screencast
        .select_sources(&session, select)
        .await?
        .response()?;

    let mut devices = SelectDevicesOptions::default()
        .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
        .set_persist_mode(PersistMode::ExplicitlyRevoked);
    if let Some(token) = opts.restore_token.as_deref().filter(|t| !t.is_empty()) {
        devices = devices.set_restore_token(token);
    }
    remote_desktop
        .select_devices(&session, devices)
        .await?
        .response()?;

    let selected = remote_desktop
        .start(&session, None, StartOptions::default())
        .await?
        .response()?;
    let stream = selected
        .streams()
        .first()
        .ok_or_else(|| PortalError::Unsupported("the screen cast returned no stream".into()))?
        .to_owned();
    let restore_token = selected.restore_token().map(str::to_string);

    let eis_fd = remote_desktop
        .connect_to_eis(&session, ConnectToEISOptions::default())
        .await?;
    let pipewire_fd = screencast
        .open_pipe_wire_remote(&session, Default::default())
        .await?;

    Ok(PortalSession {
        remote_desktop,
        screencast,
        session,
        stream,
        eis_fd,
        pipewire_fd,
        restore_token,
    })
}

/// Remembers the restore token so the user does not have to pick the screen again.
pub fn save_token(path: &Path, token: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, token)
}

pub fn load_token(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
