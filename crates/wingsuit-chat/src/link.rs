//! The session as the windows see it: one shared picture of the conversation
//! and the task, fed by a thread that reads the session's control socket.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command as Process, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rune::Waker;
use wingsuit_core::ipc::{Command, ConfirmInfo, Speaker, Update, Voice};
use wingsuit_core::ui::ConfirmOption;

/// Lines kept in the transcript.
const MAX_LINES: usize = 200;

/// One line of the conversation as the windows show it.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub who: Who,
    pub text: String,
    /// The task ended with this line.
    pub final_line: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    You,
    Agent,
    Note,
}

/// The session, as far as the windows know. Shared behind a mutex.
#[derive(Debug, Default)]
pub struct Shared {
    pub transcript: Vec<Line>,
    pub state: String,
    pub headline: String,
    pub step: u32,
    pub max_steps: u32,
    pub elapsed_seconds: u64,
    pub paused: bool,
    pub confirm: Option<ConfirmInfo>,
    pub connected: bool,
}

impl Shared {
    /// True while a task runs.
    pub fn busy(&self) -> bool {
        !self.state.is_empty() && self.state != "idle"
    }

    /// The agent's latest line, if any.
    pub fn last_agent_line(&self) -> Option<String> {
        self.transcript
            .iter()
            .rev()
            .find(|line| line.who == Who::Agent)
            .map(|line| line.text.clone())
    }

    /// One short phrase for the status pill, with progress while a task runs.
    pub fn status(&self) -> String {
        if !self.connected {
            return "Not connected".into();
        }
        let state = self.state.to_lowercase();
        let word = if state.contains("decision") {
            "Waiting for you"
        } else if state.contains("think") {
            "Thinking"
        } else if state.contains("act") {
            "Acting"
        } else if state.contains("pause") {
            "Paused"
        } else if state.contains("listen") {
            "Listening"
        } else if state.contains("done") {
            "Done"
        } else if state.contains("stop") || state.contains("error") {
            "Stopped"
        } else {
            "Ready"
        };
        if !self.busy() {
            return word.to_string();
        }
        format!(
            "{word}  step {}/{}, {}s",
            self.step, self.max_steps, self.elapsed_seconds
        )
    }

    /// Folds one update from the session into the picture.
    pub fn apply(&mut self, update: Update) {
        match update {
            Update::Status {
                state,
                headline,
                step,
                max_steps,
                elapsed_seconds,
                paused,
                confirm,
            } => {
                self.state = state;
                self.headline = headline;
                self.step = step;
                self.max_steps = max_steps;
                self.elapsed_seconds = elapsed_seconds;
                self.paused = paused;
                self.confirm = confirm;
            }
            Update::Message {
                speaker,
                text,
                final_line,
            } => {
                let who = match speaker {
                    Speaker::User => Who::You,
                    Speaker::Agent => Who::Agent,
                };
                self.push(who, text, final_line);
            }
            Update::Done {
                outcome,
                steps,
                actions_executed,
                actions_skipped,
                confirmations_asked,
                duration_seconds,
            } => {
                self.state = "idle".into();
                self.headline.clear();
                self.confirm = None;
                self.paused = false;
                self.push(
                    Who::Note,
                    format!(
                        "{outcome}. {steps} steps, {actions_executed} actions ({actions_skipped} skipped), {confirmations_asked} confirmations, {duration_seconds:.1} s"
                    ),
                    true,
                );
            }
            Update::Log { message } => {
                if !message.trim().is_empty() {
                    self.push(Who::Note, message, false);
                }
            }
        }
    }

    pub fn push(&mut self, who: Who, text: String, final_line: bool) {
        if self.transcript.len() >= MAX_LINES {
            self.transcript.remove(0);
        }
        self.transcript.push(Line {
            who,
            text,
            final_line,
        });
    }
}

/// Something happened that a window should look at.
#[derive(Debug, Clone)]
pub enum Signal {
    /// The shared picture changed, or the connection did.
    Update,
    /// The result of setting up the global hotkey.
    Hotkey(Result<(), String>),
}

/// Updates queue up here until the window's next poll. The thread that feeds
/// it wakes the window through the waker Rune hands out in setup.
#[derive(Default)]
pub struct Inbox {
    state: Mutex<(Vec<Signal>, Option<Waker>)>,
}

impl Inbox {
    pub fn set_waker(&self, waker: Waker) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1 = Some(waker);
    }

    pub fn push(&self, signal: Signal) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.0.push(signal);
        if let Some(wake) = state.1.clone() {
            wake();
        }
    }

    pub fn drain(&self) -> Vec<Signal> {
        std::mem::take(&mut self.state.lock().unwrap_or_else(|e| e.into_inner()).0)
    }
}

/// The control socket to the session, plus the shared picture.
pub struct Link {
    socket: PathBuf,
    /// The 'wingsuit' binary, able to start a session when none is running.
    launcher: Option<PathBuf>,
    writer: Mutex<Option<UnixStream>>,
    pub shared: Arc<Mutex<Shared>>,
    inboxes: Vec<Arc<Inbox>>,
}

impl Link {
    pub fn new(
        socket: PathBuf,
        launcher: Option<PathBuf>,
        shared: Arc<Mutex<Shared>>,
        inboxes: Vec<Arc<Inbox>>,
    ) -> Self {
        Self {
            socket,
            launcher,
            writer: Mutex::new(None),
            shared,
            inboxes,
        }
    }

    /// Reads the shared picture.
    pub fn picture<T>(&self, f: impl FnOnce(&Shared) -> T) -> T {
        f(&self.shared.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// Changes the shared picture.
    pub fn edit(&self, f: impl FnOnce(&mut Shared)) {
        f(&mut self.shared.lock().unwrap_or_else(|e| e.into_inner()));
    }

    pub fn paused(&self) -> bool {
        self.picture(|s| s.paused)
    }

    pub fn send(&self, command: &Command) -> bool {
        let Ok(json) = serde_json::to_string(command) else {
            return false;
        };
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer
            .as_mut()
            .is_some_and(|stream| stream.write_all(format!("{json}\n").as_bytes()).is_ok())
    }

    /// Sends a task. Empty text is ignored.
    pub fn ask(&self, text: &str) -> bool {
        let text = text.trim();
        !text.is_empty()
            && self.send(&Command::Run {
                text: text.to_string(),
                source: Voice::Operator,
            })
    }

    pub fn answer(&self, choice: ConfirmOption) -> bool {
        self.send(&Command::Confirm { choice })
    }

    pub fn toggle_pause(&self) -> bool {
        let command = if self.paused() {
            Command::Resume
        } else {
            Command::Pause
        };
        self.send(&command)
    }

    pub fn stop(&self) -> bool {
        self.send(&Command::Stop)
    }

    /// Starts the reader thread, which connects and reconnects on its own.
    pub fn start(self: &Arc<Self>) {
        let me = Arc::clone(self);
        std::thread::Builder::new()
            .name("wingsuit-session".into())
            .spawn(move || me.read_loop())
            .expect("spawning the session reader thread");
    }

    fn wake(&self) {
        for inbox in &self.inboxes {
            inbox.push(Signal::Update);
        }
    }

    fn read_loop(self: Arc<Self>) {
        // Bring a missing session up twice, then leave it to the user. A
        // session takes a few seconds to reach the desktop, so wait for it.
        let mut starts_left = 2u32;
        loop {
            if let Ok(stream) = UnixStream::connect(&self.socket) {
                self.follow(stream);
            }
            self.edit(|s| s.connected = false);
            self.wake();
            let wait =
                if starts_left > 0 && self.launcher.as_ref().is_some_and(|path| path.exists()) {
                    starts_left -= 1;
                    self.spawn_session();
                    Duration::from_secs(10)
                } else {
                    Duration::from_millis(1500)
                };
            std::thread::sleep(wait);
        }
    }

    /// Reads the socket until the session goes away.
    fn follow(&self, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(writer);
        self.edit(|s| s.connected = true);
        self.send(&Command::Status);
        self.wake();
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            if std::env::var_os("WINGSUIT_CHAT_DEBUG").is_some() {
                eprintln!("wingsuit-chat: got {line}");
            }
            match serde_json::from_str::<Update>(&line) {
                Ok(update) => {
                    self.edit(|s| s.apply(update));
                    self.wake();
                }
                // Replies such as {"error": ...} are not updates.
                Err(e) if std::env::var_os("WINGSUIT_CHAT_DEBUG").is_some() => {
                    eprintln!("wingsuit-chat: not an update ({e})")
                }
                Err(_) => {}
            }
        }
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Starts 'wingsuit listen' in the background, logging next to the session's cache.
    fn spawn_session(&self) {
        let Some(launcher) = self.launcher.clone() else {
            return;
        };
        let cache = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
            .unwrap_or_else(std::env::temp_dir)
            .join("wingsuit");
        let log = std::fs::create_dir_all(&cache).and_then(|()| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(cache.join("listen.log"))
        });
        let Ok(log) = log else {
            return;
        };
        let mut cmd = Process::new(launcher);
        cmd.arg("listen").stdin(Stdio::null());
        match log.try_clone() {
            Ok(errors) => cmd.stderr(Stdio::from(errors)),
            Err(_) => cmd.stderr(Stdio::null()),
        };
        cmd.stdout(Stdio::from(log)).process_group(0);
        let _ = cmd.spawn();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updates_fold_into_the_picture() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        assert_eq!(shared.status(), "Ready");
        assert!(!shared.busy());
        let you: Update = serde_json::from_str(
            r#"{"event":"message","speaker":"user","text":"open settings","final_line":false}"#,
        )
        .unwrap();
        let acting: Update = serde_json::from_str(r#"{"event":"status","state":"Acting","headline":"click","step":3,"max_steps":40,"elapsed_seconds":12,"paused":false,"confirm":null}"#).unwrap();
        let said: Update = serde_json::from_str(r#"{"event":"message","speaker":"agent","text":"Opening System Settings.","final_line":false}"#).unwrap();
        for update in [you, acting, said] {
            shared.apply(update);
        }
        assert!(shared.busy());
        assert_eq!(shared.status(), "Acting  step 3/40, 12s");
        assert_eq!(
            shared.last_agent_line().as_deref(),
            Some("Opening System Settings.")
        );
        assert_eq!(shared.transcript.len(), 2);
        shared.apply(Update::Done {
            outcome: "done: opened".into(),
            steps: 3,
            actions_executed: 4,
            actions_skipped: 0,
            confirmations_asked: 1,
            duration_seconds: 12.34,
        });
        assert!(!shared.busy());
        assert_eq!(shared.transcript.last().map(|l| l.who), Some(Who::Note));
        assert!(shared.transcript.last().is_some_and(|l| l.final_line));
    }

    #[test]
    fn decision_states_read_as_waiting() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        shared.state = "Needs a decision".into();
        shared.step = 5;
        shared.max_steps = 40;
        assert!(shared.status().starts_with("Waiting for you"));
        shared.connected = false;
        assert_eq!(shared.status(), "Not connected");
    }
}
