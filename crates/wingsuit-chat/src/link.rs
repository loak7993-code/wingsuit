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
use wingsuit_core::ipc::{Command, ConfirmInfo, MessageEnd, Speaker, Update, Voice};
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
    /// Identifies the line for as long as the window shows it, so an animation can be
    /// tied to this line and not to its position, which shifts when old lines go.
    pub id: u64,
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
    /// No session answered for long enough that we stopped expecting one.
    pub gave_up: bool,
    /// A session is being started for us; it takes a few seconds to reach the desktop.
    pub starting: bool,
    /// The agent spoke during the current turn.
    pub turn_said: bool,
    /// The closing line of a task, shown once its step count is known.
    pub closing: Option<Line>,
    /// Where line ids have got to.
    pub next_id: u64,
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

    /// One short phrase for the rail: what the agent is doing, never a step counter.
    pub fn status(&self) -> String {
        if !self.connected {
            return "Not connected".into();
        }
        let state = self.state.to_lowercase();
        if state.contains("decision") {
            "Waiting for you".into()
        } else if state.contains("think") {
            "Thinking".into()
        } else if state.contains("act") {
            "Acting".into()
        } else if state.contains("pause") {
            "Paused".into()
        } else if state.contains("listen") {
            "Listening".into()
        } else if state.contains("done") {
            "Done".into()
        } else if state.contains("stop") || state.contains("error") {
            "Stopped".into()
        } else {
            "Ready".into()
        }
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
                ..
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
                speaker: Speaker::User,
                text,
                ..
            } => {
                self.show_closing();
                self.turn_said = false;
                self.push(Who::You, text, false);
            }
            Update::Message {
                speaker: Speaker::Agent,
                text,
                end,
                ..
            } => match end {
                // Held until the task's step count is known.
                Some(MessageEnd::Done) => {
                    self.show_closing();
                    self.closing = Some(Line {
                        who: Who::Agent,
                        text,
                        final_line: true,
                        id: 0,
                    });
                }
                end => {
                    self.show_closing();
                    self.push(Who::Agent, text, end.is_some());
                    self.turn_said |= end.is_none();
                }
            },
            Update::Done { steps, .. } => {
                // A reply that already said it in one step needs no closing line.
                if steps > 1 || !self.turn_said {
                    self.show_closing();
                } else {
                    self.closing = None;
                }
                self.state = "idle".into();
                self.headline.clear();
                self.confirm = None;
                self.paused = false;
            }
            Update::Log { message, detail } => {
                if !detail && !message.trim().is_empty() {
                    self.show_closing();
                    self.push(Who::Note, message, false);
                }
            }
        }
    }

    fn show_closing(&mut self) {
        if let Some(line) = self.closing.take() {
            let Line {
                who,
                text,
                final_line,
                ..
            } = line;
            self.push(who, text, final_line);
        }
    }

    pub fn push(&mut self, who: Who, text: String, final_line: bool) {
        if self.transcript.len() >= MAX_LINES {
            self.transcript.remove(0);
        }
        self.next_id += 1;
        self.transcript.push(Line {
            who,
            text,
            final_line,
            id: self.next_id - 1,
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

    pub fn busy(&self) -> bool {
        self.picture(|s| s.busy())
    }

    pub fn paused(&self) -> bool {
        self.picture(|s| s.paused)
    }

    pub fn send(&self, command: &Command) -> bool {
        let Ok(json) = serde_json::to_string(command) else {
            return false;
        };
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let sent = writer
            .as_mut()
            .is_some_and(|stream| stream.write_all(format!("{json}\n").as_bytes()).is_ok());
        if !sent {
            // Say so in the window instead of dropping the press on the floor.
            *writer = None;
            self.edit(|s| {
                s.connected = false;
                s.push(
                    Who::Note,
                    "That could not be sent: the session is not connected.".into(),
                    false,
                );
            });
            self.wake();
        }
        sent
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
        // Bring a missing session up twice, then leave it to the user.
        let mut starts_left = 2u32;
        loop {
            // A session that is merely busy answers within a moment. Only one
            // that stays unreachable for a few seconds counts as gone.
            let mut stream = None;
            let tried = std::time::Instant::now();
            while stream.is_none() && tried.elapsed() < Duration::from_secs(3) {
                stream = UnixStream::connect(&self.socket).ok();
                if stream.is_none() {
                    self.edit(|s| s.connected = false);
                    self.wake();
                    std::thread::sleep(Duration::from_millis(400));
                }
            }
            if let Some(stream) = stream {
                eprintln!("wingsuit-chat: connected to the session");
                let me = Arc::clone(&self);
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    me.follow(stream)
                }));
                if outcome.is_err() {
                    eprintln!("wingsuit-chat: the session reader panicked; starting it again");
                }
                eprintln!("wingsuit-chat: lost the session");
                self.edit(|s| s.connected = false);
                self.wake();
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
            if starts_left > 0 && self.launcher.as_ref().is_some_and(|path| path.exists()) {
                starts_left -= 1;
                eprintln!("wingsuit-chat: no session answers; starting one");
                self.edit(|s| s.starting = true);
                self.wake();
                self.spawn_session();
                // A fresh session takes a few seconds to reach the desktop.
                let deadline = std::time::Instant::now() + Duration::from_secs(45);
                while std::time::Instant::now() < deadline
                    && !UnixStream::connect(&self.socket).is_ok()
                {
                    std::thread::sleep(Duration::from_millis(500));
                }
                self.edit(|s| s.starting = false);
            } else {
                // Nothing is coming until the user starts a session; say so and keep trying.
                self.edit(|s| s.gave_up = true);
            }
            self.wake();
            std::thread::sleep(Duration::from_millis(1500));
        }
    }

    /// Reads the socket until the session goes away.
    fn follow(&self, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        *self.writer.lock().unwrap_or_else(|e| e.into_inner()) = Some(writer);
        self.edit(|s| {
            s.connected = true;
            s.gave_up = false;
            s.starting = false;
        });
        // Watch, not Status: a status request is answered and then the session hangs up.
        self.send(&Command::Watch);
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

    fn lines(shared: &Shared) -> Vec<(&'static str, &str)> {
        shared
            .transcript
            .iter()
            .map(|l| {
                (
                    match l.who {
                        Who::You => "you",
                        Who::Agent => "agent",
                        Who::Note => "note",
                    },
                    l.text.as_str(),
                )
            })
            .collect()
    }

    fn feed(shared: &mut Shared, raw: &[&str]) {
        for raw in raw {
            shared.apply(serde_json::from_str(raw).unwrap());
        }
    }

    #[test]
    fn a_one_step_reply_shows_only_the_conversation() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        feed(
            &mut shared,
            &[
                r#"{"event":"message","speaker":"user","text":"hiiiii","final_line":false}"#,
                r#"{"event":"message","speaker":"agent","text":"Hi! What would you like me to help with?","final_line":false}"#,
                r#"{"event":"message","speaker":"agent","text":"Greeted the operator; no task given yet.","final_line":true,"end":"done"}"#,
                r#"{"event":"log","message":"frames 1, tokens 1591 in / 88 out, cost unknown","detail":true}"#,
                r#"{"event":"done","outcome":"done: greeted","steps":1,"actions_executed":0,"actions_skipped":0,"confirmations_asked":0,"duration_seconds":4.8}"#,
            ],
        );
        assert_eq!(
            lines(&shared),
            [
                ("you", "hiiiii"),
                ("agent", "Hi! What would you like me to help with?")
            ]
        );
        assert!(!shared.busy());
        assert_eq!(shared.status(), "Ready");
    }

    #[test]
    fn a_real_task_keeps_its_closing_line() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        feed(
            &mut shared,
            &[
                r#"{"event":"message","speaker":"user","text":"open the display settings","final_line":false}"#,
                r#"{"event":"status","state":"Acting","headline":"click","step":1,"max_steps":40,"elapsed_seconds":1,"paused":false}"#,
                r#"{"event":"message","speaker":"agent","text":"Opening System Settings.","final_line":false}"#,
                r#"{"event":"message","speaker":"agent","text":"The Display page is open.","final_line":true,"end":"done"}"#,
                r#"{"event":"done","outcome":"done: opened","steps":3,"actions_executed":4,"actions_skipped":0,"confirmations_asked":0,"duration_seconds":9.5}"#,
            ],
        );
        assert_eq!(
            lines(&shared),
            [
                ("you", "open the display settings"),
                ("agent", "Opening System Settings."),
                ("agent", "The Display page is open."),
            ]
        );
    }

    #[test]
    fn a_reply_with_no_words_of_its_own_and_a_task_that_failed_still_show_something() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        feed(
            &mut shared,
            &[
                r#"{"event":"message","speaker":"user","text":"check the time","final_line":false}"#,
                r#"{"event":"message","speaker":"agent","text":"It is 21:30.","final_line":true,"end":"done"}"#,
                r#"{"event":"done","outcome":"done","steps":1,"actions_executed":0,"actions_skipped":0,"confirmations_asked":0,"duration_seconds":3.0}"#,
            ],
        );
        assert_eq!(lines(&shared).last(), Some(&("agent", "It is 21:30.")));
        feed(
            &mut shared,
            &[
                r#"{"event":"message","speaker":"user","text":"delete everything","final_line":false}"#,
                r#"{"event":"message","speaker":"agent","text":"denied by policy: deleting is off limits","final_line":true,"end":"failed"}"#,
                r#"{"event":"log","message":"nothing is waiting for an answer","final_line":false}"#,
                r#"{"event":"done","outcome":"denied","steps":0,"actions_executed":0,"actions_skipped":0,"confirmations_asked":0,"duration_seconds":0.1}"#,
            ],
        );
        assert_eq!(
            lines(&shared),
            [
                ("you", "check the time"),
                ("agent", "It is 21:30."),
                ("you", "delete everything"),
                ("agent", "denied by policy: deleting is off limits"),
                ("note", "nothing is waiting for an answer"),
            ]
        );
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

    #[test]
    fn every_line_has_its_own_id_for_as_long_as_it_is_shown() {
        let mut shared = Shared::default();
        for n in 0..(MAX_LINES + 3) {
            shared.push(Who::Agent, format!("line {n}"), false);
        }
        let ids = shared.transcript.iter().map(|l| l.id).collect::<Vec<_>>();
        assert_eq!(shared.transcript.len(), MAX_LINES);
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids rise: {ids:?}");
        // The oldest lines are gone and the rest keep the ids they were born with.
        assert_eq!(ids[0], 3);
        assert_eq!(ids.last(), Some(&(MAX_LINES as u64 + 2)));
    }

    #[test]
    fn a_running_task_shows_what_it_is_doing_not_how_far_it_has_got() {
        let mut shared = Shared {
            connected: true,
            ..Shared::default()
        };
        shared.state = "Acting".into();
        shared.step = 7;
        shared.max_steps = 40;
        shared.elapsed_seconds = 19;
        assert_eq!(shared.status(), "Acting");
        assert!(shared.busy());
        shared.state = "idle".into();
        assert_eq!(shared.status(), "Ready");
        assert!(!shared.busy());
    }
}
