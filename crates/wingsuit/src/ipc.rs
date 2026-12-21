//! Control socket: newline-delimited JSON between 'wingsuit listen' and the
//! one-shot commands (say, stop, pause, resume, status). Bind it to a shortcut
//! such as Meta+Space running 'wingsuit say' to get a system-wide hotkey.

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};
use wingsuit_core::provenance::Source;

/// A command for the running session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Start a task, or steer the running one.
    Run {
        text: String,
        #[serde(default)]
        source: Voice,
    },
    /// Add an instruction to the running task.
    Steer {
        text: String,
        #[serde(default)]
        source: Voice,
    },
    Stop,
    Pause,
    Resume,
    Status,
    Quit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Voice {
    #[default]
    Operator,
    Unverified,
    Verified,
}

impl From<Voice> for Source {
    fn from(v: Voice) -> Source {
        match v {
            Voice::Operator => Source::Operator,
            Voice::Unverified => Source::Voice { verified: false },
            Voice::Verified => Source::Voice { verified: true },
        }
    }
}

/// What the session tells its clients.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Update {
    Status {
        state: String,
        headline: String,
        step: u32,
        max_steps: u32,
        elapsed_seconds: u64,
        paused: bool,
    },
    Done {
        outcome: String,
        steps: u32,
        actions_executed: u32,
        actions_skipped: u32,
        confirmations_asked: u32,
        duration_seconds: f64,
    },
    Log {
        message: String,
    },
}

/// Serves the control socket until the command channel closes.
pub async fn serve(
    path: &Path,
    commands: mpsc::Sender<Command>,
    updates: broadcast::Receiver<Update>,
) -> std::io::Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    loop {
        let (stream, _) = listener.accept().await?;
        let commands = commands.clone();
        let updates = updates.resubscribe();
        tokio::spawn(async move {
            if let Err(e) = handle(stream, commands, updates).await {
                tracing::debug!(error = %e, "control client ended");
            }
        });
    }
}

async fn handle(
    stream: UnixStream,
    commands: mpsc::Sender<Command>,
    mut updates: broadcast::Receiver<Update>,
) -> std::io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                if line.trim().is_empty() { continue; }
                let command: Command = match serde_json::from_str(line.trim()) {
                    Ok(c) => c,
                    Err(e) => {
                        let reply = serde_json::json!({ "error": format!("unknown command: {e}") });
                        write.write_all(format!("{reply}\n").as_bytes()).await?;
                        continue;
                    }
                };
                let status_only = matches!(command, Command::Status);
                commands.send(command).await.map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "session is gone"))?;
                if status_only {
                    // The session answers a status query with one update.
                    match tokio::time::timeout(Duration::from_secs(2), updates.recv()).await {
                        Ok(Ok(update)) => write.write_all(format!("{}\n", serde_json::to_string(&update).unwrap_or_default()).as_bytes()).await?,
                        _ => write.write_all(b"{\"event\":\"log\",\"message\":\"no status available\"}\n").await?,
                    }
                    return Ok(());
                }
            }
            update = updates.recv() => {
                let update = update.map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "session closed"))?;
                write.write_all(format!("{}\n", serde_json::to_string(&update).unwrap_or_default()).as_bytes()).await?;
            }
        }
    }
}

/// Sends one command to the session and returns its reply, if any.
pub async fn send(path: &Path, command: &Command) -> anyhow::Result<Option<Update>> {
    let connect = UnixStream::connect(path).await.map_err(|e| {
        anyhow::anyhow!(
            "no wingsuit session is listening at {} ({e})",
            path.display()
        )
    })?;
    let stream = tokio::time::timeout(Duration::from_secs(3), async {
        Ok::<_, std::io::Error>(connect)
    })
    .await??;
    let (read, mut write) = stream.into_split();
    write
        .write_all(format!("{}\n", serde_json::to_string(command)?).as_bytes())
        .await?;
    if matches!(command, Command::Status) {
        let mut line = String::new();
        let mut reader = BufReader::new(read);
        tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line)).await??;
        let update: Update = serde_json::from_str(line.trim())?;
        Ok(Some(update))
    } else {
        write.shutdown().await?;
        Ok(None)
    }
}

/// Reads newline-delimited commands from stdin, for 'wingsuit listen --stdin'.
pub async fn stdin_commands(commands: mpsc::Sender<Command>) {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Ok(command) = serde_json::from_str::<Command>(line.trim()) {
            if commands.send(command).await.is_err() {
                break;
            }
        } else if !line.trim().is_empty()
            && commands
                .send(Command::Run {
                    text: line.trim().to_string(),
                    source: Voice::Operator,
                })
                .await
                .is_err()
        {
            break;
        }
    }
}
