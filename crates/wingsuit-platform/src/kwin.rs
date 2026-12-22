//! KDE bridge. KWin 6 exposes no Wayland protocol for window lists, so
//! wingsuit loads a small script into the compositor (the route kdotool takes)
//! that reports windows, focus and the cursor position over the session bus.
//! The cursor is pushed several times a second by a timer inside the script,
//! so the agent reads it from memory; a KWin without that timer still answers
//! a one-shot script.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use zbus::object_server::InterfaceRef;
use zbus::{Connection, interface, proxy};

pub const BUS_NAME: &str = "dev.wingsuit.KWinBridge";
const SCRIPT_NAME: &str = "wingsuit-bridge";

#[derive(Debug, thiserror::Error)]
pub enum KwinError {
    #[error("{0}")]
    Dbus(#[from] zbus::Error),
    #[error("this is not a KDE Plasma session with KWin scripting ({0})")]
    NotKde(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
}

/// KWin reports half-pixel geometry for windows on scaled outputs; round it.
fn pixels<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i32, D::Error> {
    let value = f64::deserialize(deserializer)?;
    Ok(value.round() as i32)
}

/// KWin reports -1 for windows without a process; 0 means the same to us.
fn process_id<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let value = i64::deserialize(deserializer)?;
    Ok(value.max(0) as u32)
}

/// A window as KWin sees it. Geometry is in logical screen pixels.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct KWinWindow {
    pub id: String,
    pub cls: String,
    pub title: String,
    #[serde(deserialize_with = "pixels")]
    pub x: i32,
    #[serde(deserialize_with = "pixels")]
    pub y: i32,
    #[serde(deserialize_with = "pixels")]
    pub w: i32,
    #[serde(deserialize_with = "pixels")]
    pub h: i32,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub minimized: bool,
    #[serde(default)]
    pub normal: bool,
    #[serde(default, deserialize_with = "process_id")]
    pub pid: u32,
    /// Place in the stacking order, bottom first. -1 when KWin did not say.
    #[serde(default = "unknown_order")]
    pub z: i32,
}

fn unknown_order() -> i32 {
    -1
}

/// Windows that belong to wingsuit itself: the chat window, the bubble.
pub fn is_ours(window: &KWinWindow) -> bool {
    window.cls.starts_with("wingsuit")
}

/// A cursor position older than this is asked for again rather than trusted.
pub const CURSOR_FRESH: Duration = Duration::from_millis(150);
/// How often the bridge script pushes the cursor position, in milliseconds.
pub const CURSOR_POLL_MS: u32 = 50;

#[derive(Debug, Default)]
pub struct KWinState {
    pub windows: Vec<KWinWindow>,
    pub cursor: Option<(f64, f64)>,
    /// When the last cursor position arrived, from the feed or a one-shot script.
    pub cursor_at: Option<Instant>,
    pub updated: Option<Instant>,
    /// The last active window that was not ours. Our chat window takes focus
    /// whenever the operator types into it; the agent keeps looking at the
    /// window that was in front before that.
    pub last_foreign_active: Option<KWinWindow>,
}

impl KWinState {
    /// The cursor position when it is recent enough to trust, without asking KWin.
    pub fn fresh_cursor(&self) -> Option<(f64, f64)> {
        let fresh = self.cursor_at?.elapsed() < CURSOR_FRESH;
        fresh.then_some(self.cursor).flatten()
    }

    /// The window KWin says is active.
    pub fn active(&self) -> Option<&KWinWindow> {
        self.windows.iter().find(|w| w.active)
    }

    /// The window the agent should treat as focused: the active one when it is
    /// not ours, else the last one of the operator's that was.
    pub fn focused(&self) -> Option<&KWinWindow> {
        match self.active() {
            Some(window) if !is_ours(window) => Some(window),
            _ => self
                .last_foreign_active
                .as_ref()
                .filter(|last| self.windows.iter().any(|w| w.id == last.id)),
        }
    }

    /// Called whenever the window list changes.
    pub fn note_active(&mut self) {
        if let Some(window) = self.windows.iter().find(|w| w.active && !is_ours(w)) {
            self.last_foreign_active = Some(window.clone());
        }
    }
}

struct Bridge {
    state: Arc<Mutex<KWinState>>,
}

/// KWin exposes camelCase member names, so each one is spelled out.
#[proxy(interface = "org.kde.kwin.Scripting")]
trait Scripting {
    #[zbus(name = "loadScript")]
    fn load_script(&self, path: &str, name: &str) -> zbus::Result<i32>;
    /// Starts every loaded script; KWin 6 exposes no per-script start.
    #[zbus(name = "start")]
    fn start(&self) -> zbus::Result<()>;
    #[zbus(name = "unloadScript")]
    fn unload_script(&self, name: &str) -> zbus::Result<bool>;
    #[zbus(name = "isScriptLoaded")]
    fn is_script_loaded(&self, name: &str) -> zbus::Result<bool>;
}

#[interface(name = "dev.wingsuit.KWinBridge")]
impl Bridge {
    #[zbus(name = "windows")]
    async fn windows(&mut self, json: String) {
        // One odd window must not cost us the whole list.
        let windows: Vec<KWinWindow> = match serde_json::from_str::<Vec<serde_json::Value>>(&json) {
            Ok(items) => items
                .into_iter()
                .filter_map(|item| match serde_json::from_value::<KWinWindow>(item) {
                    Ok(window) => Some(window),
                    Err(e) => {
                        tracing::warn!(error = %e, "kwin bridge skipped a window it could not read");
                        None
                    }
                })
                .collect(),
            Err(e) => {
                tracing::warn!(error = %e, "kwin bridge received unparsable window data");
                return;
            }
        };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.windows = windows;
        state.note_active();
        state.updated = Some(Instant::now());
    }

    /// Messages from the scripts, so failures inside the compositor are visible.
    #[zbus(name = "log")]
    async fn log(&mut self, message: String) {
        tracing::info!(target: "wingsuit::kwin", "kwin script: {message}");
    }

    /// The script sends the position as "x,y" so the call does not depend on how KWin marshals numbers.
    #[zbus(name = "cursor")]
    async fn cursor(&mut self, position: String) {
        let mut parts = position.split(',');
        if let (Some(Ok(x)), Some(Ok(y))) = (
            parts.next().map(str::parse::<f64>),
            parts.next().map(str::parse::<f64>),
        ) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cursor = Some((x, y));
            state.cursor_at = Some(Instant::now());
        }
    }

    async fn ping(&mut self) -> u32 {
        1
    }
}

const LIST_JS: &str = r##"
var WINGSUIT_BUS = "dev.wingsuit.KWinBridge";
var WINGSUIT_PATH = "/kwin";
var WINGSUIT_IFACE = "dev.wingsuit.KWinBridge";

function wingsuitLog(message) {
    callDBus(WINGSUIT_BUS, WINGSUIT_PATH, WINGSUIT_IFACE, "log", "" + message);
}

function wingsuitList() {
    try {
        var out = [];
        var list = workspace.windowList ? workspace.windowList() : workspace.clientList();
        var wingsuitOrder = null;
        try { wingsuitOrder = workspace.stackingOrder; } catch (e) {}
        for (var i = 0; i < list.length; i++) {
            var w = list[i];
            if (!(w.normalWindow || w.dialog || w.utility)) { continue; }
            var g = w.frameGeometry;
            out.push({
                id: w.internalId.toString(),
                cls: "" + w.resourceClass,
                title: "" + w.caption,
                x: Math.round(g.x), y: Math.round(g.y), w: Math.round(g.width), h: Math.round(g.height),
                active: w.active,
                minimized: w.minimized,
                normal: w.normalWindow,
                pid: w.pid,
                z: wingsuitOrder ? wingsuitOrder.indexOf(w) : -1
            });
        }
        callDBus(WINGSUIT_BUS, WINGSUIT_PATH, WINGSUIT_IFACE, "windows", JSON.stringify(out));
    } catch (e) {
        wingsuitLog("list failed: " + e);
    }
}
"##;

const BRIDGE_TAIL: &str = r##"
function wingsuitWatch(w) {
    if (!w || w.__wingsuitWatched) { return; }
    try {
        w.__wingsuitWatched = true;
        if (w.frameGeometryChanged) { w.frameGeometryChanged.connect(wingsuitList); }
        // A tab that opens a password manager changes the caption, nothing else.
        if (w.captionChanged) { w.captionChanged.connect(wingsuitList); }
    } catch (e) {
        wingsuitLog("watch failed: " + e);
    }
}

// The cursor position, pushed several times a second: the agent reads it from
// memory, and a one-shot script is only needed on a KWin without QTimer.
function wingsuitWatchCursor() {
    try {
        var timer = new QTimer();
        timer.interval = __POLL__;
        timer.timeout.connect(function() {
            try {
                var c = workspace.cursorPos;
                callDBus(WINGSUIT_BUS, WINGSUIT_PATH, WINGSUIT_IFACE, "cursor", c.x + "," + c.y);
            } catch (e) { wingsuitLog("cursor poll failed: " + e); }
        });
        timer.start();
        wingsuitLog("cursor feed every " + __POLL__ + " ms");
    } catch (e) {
        wingsuitLog("no cursor feed on this KWin (" + e + "); the cursor is read with a one-shot script");
    }
}

try {
    wingsuitList();
    wingsuitWatchCursor();
    workspace.windowActivated.connect(wingsuitList);
    workspace.windowAdded.connect(function(w) { wingsuitWatch(w); wingsuitList(); });
    workspace.windowRemoved.connect(wingsuitList);
    if (workspace.windowMinimized) { workspace.windowMinimized.connect(wingsuitList); }
    if (workspace.windowUnminimized) { workspace.windowUnminimized.connect(wingsuitList); }
    var wingsuitAll = workspace.windowList ? workspace.windowList() : workspace.clientList();
    for (var j = 0; j < wingsuitAll.length; j++) { wingsuitWatch(wingsuitAll[j]); }
    wingsuitLog("bridge loaded with " + wingsuitAll.length + " windows");
} catch (e) {
    wingsuitLog("setup failed: " + e);
}
"##;

/// The full bridge script: the list function plus the signal hooks.
pub fn bridge_script() -> String {
    format!(
        "// wingsuit bridge: reports window state to the wingsuit agent over the session bus.\n{LIST_JS}{BRIDGE_TAIL}"
    )
    .replace("__POLL__", &CURSOR_POLL_MS.to_string())
}

/// A one-shot script that reports the window list once.
fn refresh_script() -> String {
    format!("{LIST_JS}\nwingsuitList();\n")
}

/// A one-shot script that reports the cursor position once.
fn cursor_script() -> String {
    format!(
        "{LIST_JS}\ntry {{ var __wsCp = workspace.cursorPos; callDBus(WINGSUIT_BUS, WINGSUIT_PATH, WINGSUIT_IFACE, \"cursor\", __wsCp.x + \",\" + __wsCp.y); }} catch (e) {{ wingsuitLog(\"cursor failed: \" + e); }}\n"
    )
}

/// Live connection to KWin's scripting engine.
pub struct KWinBridge {
    scripting: ScriptingProxy<'static>,
    state: Arc<Mutex<KWinState>>,
    /// Script id KWin assigned to the bridge script (informational).
    pub script_id: i32,
    script_dir: PathBuf,
    oneshots: AtomicU32,
    _conn: Connection,
    _iface: InterfaceRef<Bridge>,
}

/// Connects to KWin and loads the bridge script. Fails with NotKde on other desktops.
pub async fn connect(cache_dir: &Path) -> Result<KWinBridge, KwinError> {
    let conn = Connection::session().await?;
    let scripting: ScriptingProxy<'static> =
        ScriptingProxy::new(&conn, "org.kde.KWin", "/Scripting")
            .await
            .map_err(|e| KwinError::NotKde(e.to_string()))?;
    let probe: Result<bool, _> = scripting.is_script_loaded(SCRIPT_NAME).await;
    if probe.is_err() {
        return Err(KwinError::NotKde(
            "org.kde.kwin.Scripting did not answer".into(),
        ));
    }
    let state = Arc::new(Mutex::new(KWinState::default()));
    let conn = zbus::connection::Builder::session()
        .name(BUS_NAME)
        .serve_at(
            "/kwin",
            Bridge {
                state: Arc::clone(&state),
            },
        )
        .build()
        .await?;
    let iface = conn
        .object_server()
        .interface::<_, Bridge>("/kwin")
        .await
        .map_err(KwinError::Dbus)?;
    let script_dir = cache_dir.join("kwin");
    std::fs::create_dir_all(&script_dir)?;

    if scripting
        .is_script_loaded(SCRIPT_NAME)
        .await
        .unwrap_or(false)
    {
        let _ = scripting.unload_script(SCRIPT_NAME).await;
    }
    let path = script_dir.join("bridge.js");
    std::fs::write(&path, bridge_script())?;
    let id = scripting
        .load_script(path.to_str().unwrap_or_default(), SCRIPT_NAME)
        .await?;
    if id < 0 {
        return Err(KwinError::NotKde("KWin refused the bridge script".into()));
    }
    scripting.start().await?;
    let bridge = KWinBridge {
        scripting,
        state,
        script_id: id,
        script_dir,
        oneshots: AtomicU32::new(0),
        _conn: conn,
        _iface: iface,
    };
    // The script reports the initial window list as soon as it starts.
    for _ in 0..50 {
        if bridge
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .updated
            .is_some()
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(bridge)
}

impl KWinBridge {
    pub fn state(&self) -> Arc<Mutex<KWinState>> {
        Arc::clone(&self.state)
    }

    /// Runs a tiny script once and removes it again.
    async fn oneshot(&self, body: &str) -> Result<(), KwinError> {
        let n = self.oneshots.fetch_add(1, Ordering::Relaxed);
        let name = format!("wingsuit-oneshot-{n}");
        let path = self.script_dir.join(format!("{name}.js"));
        std::fs::write(&path, body)?;
        let id = self
            .scripting
            .load_script(path.to_str().unwrap_or_default(), &name)
            .await?;
        if id < 0 {
            return Err(KwinError::NotKde("KWin refused a one-shot script".into()));
        }
        self.scripting.start().await?;
        // KWin loads the file asynchronously; unloading too early means the script never ran.
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        let _ = self.scripting.unload_script(&name).await;
        let _ = std::fs::remove_file(&path);
        Ok(())
    }

    /// Asks KWin for a fresh window list.
    pub async fn refresh(&self) -> Result<(), KwinError> {
        self.oneshot(&refresh_script()).await
    }

    /// The pointer position in logical screen pixels: from the script's feed
    /// when that is fresh, else from a one-shot script.
    pub async fn cursor(&self) -> Result<(f64, f64), KwinError> {
        if let Some(c) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .fresh_cursor()
        {
            return Ok(c);
        }
        {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.cursor = None;
        }
        self.oneshot(&cursor_script()).await?;
        for _ in 0..50 {
            if let Some(c) = self.state.lock().unwrap_or_else(|e| e.into_inner()).cursor {
                return Ok(c);
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        Err(KwinError::NotKde(
            "KWin did not report the cursor position".into(),
        ))
    }

    /// Unloads the bridge script so nothing stays behind in the compositor.
    pub async fn unload(&self) -> Result<(), KwinError> {
        let _ = self.scripting.unload_script(SCRIPT_NAME).await;
        Ok(())
    }
}

impl Drop for KWinBridge {
    fn drop(&mut self) {
        // Best effort: scripts unload asynchronously; a stale script is harmless and replaced on the next start.
    }
}

#[cfg(test)]
mod tests {

    fn window(id: &str, cls: &str, active: bool) -> KWinWindow {
        serde_json::from_value(serde_json::json!({
            "id": id, "cls": cls, "title": id, "x": 0, "y": 0, "w": 10, "h": 10, "active": active
        }))
        .unwrap()
    }

    #[test]
    fn the_agent_keeps_looking_at_the_operators_window_when_ours_takes_focus() {
        let mut state = KWinState {
            windows: vec![
                window("a", "org.kde.kate", true),
                window("b", "dolphin", false),
            ],
            ..KWinState::default()
        };
        state.note_active();
        assert_eq!(state.focused().map(|w| w.id.as_str()), Some("a"));

        // The operator types a task into the chat window: it becomes active.
        state.windows = vec![
            window("a", "org.kde.kate", false),
            window("b", "dolphin", false),
            window("c", "wingsuit-chat", true),
        ];
        state.note_active();
        assert_eq!(state.active().map(|w| w.id.as_str()), Some("c"));
        assert_eq!(state.focused().map(|w| w.id.as_str()), Some("a"));

        // Kate is closed: nothing of the operator's is remembered any more.
        state.windows.retain(|w| w.id != "a");
        assert_eq!(state.focused(), None);
    }

    #[test]
    fn half_pixel_geometry_and_odd_entries_survive() {
        let json = r#"[
            {"id":"1","cls":"kate","title":"notes.txt","x":645.5,"y":120,"w":800.25,"h":599.5,"active":true},
            {"id":"2","cls":"org.kde.konsole","title":"shell","x":0,"y":0,"w":640,"h":480},
            {"id":"3","cls":"broken"},
            {"id":"4","cls":"plasmashell","title":"Panel","x":0,"y":0,"w":1920,"h":36,"pid":-1}
        ]"#;
        let windows: Vec<serde_json::Value> = serde_json::from_str(json).unwrap();
        let parsed: Vec<KWinWindow> = windows
            .into_iter()
            .filter_map(|item| serde_json::from_value::<KWinWindow>(item).ok())
            .collect();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[2].pid, 0);
        assert_eq!(
            (parsed[0].x, parsed[0].y, parsed[0].w, parsed[0].h),
            (646, 120, 800, 600)
        );
        assert!(parsed[0].active);
    }

    use super::*;

    #[test]
    fn parses_window_json_from_the_script() {
        let json = r#"[{"id":"{1234}","cls":"org.kde.dolphin","title":"Home","x":0,"y":30,"w":1200,"h":800,"active":true,"minimized":false,"normal":true,"pid":42}]"#;
        let windows: Vec<KWinWindow> = serde_json::from_str(json).unwrap();
        assert_eq!(windows.len(), 1);
        let state = KWinState {
            windows,
            cursor: Some((1.0, 2.0)),
            ..KWinState::default()
        };
        assert_eq!(
            state.active().map(|w| w.cls.as_str()),
            Some("org.kde.dolphin")
        );
        assert!(bridge_script().contains("callDBus"));
        assert!(bridge_script().contains("windowActivated"));
        assert!(bridge_script().contains("captionChanged"));
        assert!(bridge_script().contains("stackingOrder"));
        assert!(refresh_script().contains("wingsuitList"));
    }

    #[test]
    fn the_bridge_pushes_the_cursor_from_a_timer_and_names_its_interval() {
        let script = bridge_script();
        assert!(script.contains("new QTimer()"));
        assert!(script.contains(&format!("timer.interval = {CURSOR_POLL_MS};")));
        assert!(script.contains("\"cursor\""));
        assert!(script.contains("no cursor feed on this KWin"));
        assert!(!script.contains("__POLL__"), "every placeholder is filled");
        // A fresh reading is served from memory; an old one is not.
        let state = KWinState {
            cursor: Some((3.0, 4.0)),
            cursor_at: Some(Instant::now()),
            ..KWinState::default()
        };
        assert_eq!(state.fresh_cursor(), Some((3.0, 4.0)));
        let old = KWinState {
            cursor_at: Some(Instant::now() - CURSOR_FRESH - Duration::from_millis(1)),
            ..state
        };
        assert_eq!(old.fresh_cursor(), None);
    }
}
