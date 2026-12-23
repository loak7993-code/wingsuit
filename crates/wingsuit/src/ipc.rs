//! Control socket: newline-delimited JSON between 'wingsuit listen' and its
//! clients (say, stop, pause, resume, status, the console, the chat window).
//! Bind 'wingsuit bubble' to a shortcut such as Meta+Space to get a system-wide
//! hotkey for the quick bubble.

use std::path::Path;
use std::time::Duration;

use std::os::unix::fs::PermissionsExt;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};

pub use wingsuit_core::ipc::{Command, Update, Voice};

/// Serves the control socket until the command channel closes.
pub async fn serve(
    path: &Path,
    commands: mpsc::Sender<Command>,
    updates: broadcast::Receiver<Update>,
) -> std::io::Result<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let listener = UnixListener::bind(path)?;
    // Whatever the umask: only this user may talk to the session.
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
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
    updates: broadcast::Receiver<Update>,
) -> std::io::Result<()> {
    if !peer_is_me(&stream) {
        tracing::warn!("a client of another user tried to reach the control socket; refused");
        return Ok(());
    }
    tracing::info!("a control client connected");
    let result = talk(stream, commands, updates).await;
    if let Err(e) = &result {
        tracing::info!(error = %e, "control client ended");
    }
    result
}

async fn talk(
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
                let watch = matches!(command, Command::Watch);
                let status_only = watch || matches!(command, Command::Status);
                commands.send(command).await.map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "session is gone"))?;
                if status_only {
                    // The session answers a status query with one update. A
                    // one-shot client is done; a watcher stays for the rest.
                    match tokio::time::timeout(Duration::from_secs(2), updates.recv()).await {
                        Ok(Ok(update)) => write.write_all(format!("{}\n", serde_json::to_string(&update).unwrap_or_default()).as_bytes()).await?,
                        _ => write.write_all(b"{\"event\":\"log\",\"message\":\"no status available\"}\n").await?,
                    }
                    if !watch {
                        return Ok(());
                    }
                }
            }
            update = updates.recv() => {
                // A client that fell behind skips what it missed; it is not cut off.
                let update = match update {
                    Ok(update) => update,
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        tracing::info!(missed, "a control client fell behind and skips missed updates");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "session closed"));
                    }
                };
                write.write_all(format!("{}\n", serde_json::to_string(&update).unwrap_or_default()).as_bytes()).await?;
            }
        }
    }
}

/// True when the process on the other end runs as this user, as the kernel
/// reports it. A socket file alone is not proof of who connected.
fn peer_is_me(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd;
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = u32::try_from(std::mem::size_of::<libc::ucred>()).unwrap_or(u32::MAX);
    // SAFETY: ucred is three plain integers and the kernel writes at most its size.
    let ok = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        ) == 0
    };
    // SAFETY: geteuid only reads.
    ok && cred.uid == unsafe { libc::geteuid() }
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

/// The console: a window where you type tasks and read what the session does.
pub async fn console(path: &Path) -> anyhow::Result<()> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let stream = UnixStream::connect(path).await.map_err(|e| {
        anyhow::anyhow!(
            "no wingsuit session is listening at {} ({e}). Start one with: wingsuit listen",
            path.display()
        )
    })?;
    println!("wingsuit console. Type a task and press Enter. Also: :pause  :resume  :stop  :quit");
    let (read, mut write) = stream.into_split();
    let mut printer = tokio::spawn(async move {
        let mut lines = BufReader::new(read).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            match serde_json::from_str::<Update>(&line) {
                Ok(update) => println!("{}", update.describe()),
                Err(_) => println!("{line}"),
            }
        }
    });
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    loop {
        let line = tokio::select! {
            _ = &mut printer => { println!("the session closed."); break; }
            line = input.next_line() => match line { Ok(Some(line)) => line, _ => break },
        };
        let line = line.trim().to_string();
        let command = match line.as_str() {
            "" => continue,
            ":quit" | ":q" | "/quit" => break,
            ":pause" | "/pause" => Command::Pause,
            ":resume" | "/resume" => Command::Resume,
            ":stop" | "/stop" => Command::Stop,
            ":approve" | "/approve" | ":yes" | "/yes" | ":y" => Command::Confirm {
                choice: wingsuit_core::ui::ConfirmOption::Approve,
            },
            ":deny" | "/deny" | ":no" | "/no" | ":n" => Command::Confirm {
                choice: wingsuit_core::ui::ConfirmOption::Deny,
            },
            other => Command::Run {
                text: other.to_string(),
                source: Voice::Operator,
            },
        };
        let json = serde_json::to_string(&command)?;
        if write
            .write_all(format!("{json}\n").as_bytes())
            .await
            .is_err()
        {
            break;
        }
        write.flush().await?;
    }
    printer.abort();
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use wingsuit_core::ipc::Speaker;

    /// A stand-in session: answers status queries, echoes a task, reports it done.
    async fn fake_session(
        mut commands: mpsc::Receiver<Command>,
        updates: broadcast::Sender<Update>,
    ) {
        while let Some(command) = commands.recv().await {
            match command {
                Command::Status | Command::Watch => {
                    let _ = updates.send(Update::Status {
                        state: "idle".into(),
                        headline: String::new(),
                        step: 0,
                        max_steps: 0,
                        elapsed_seconds: 0,
                        paused: false,
                        confirm: None,
                        window: String::new(),
                        stream: None,
                    });
                }
                Command::Run { text, .. } => {
                    let _ = updates.send(Update::Message {
                        speaker: Speaker::User,
                        text,
                        final_line: false,
                        end: None,
                    });
                    let _ = updates.send(Update::Done {
                        outcome: "done".into(),
                        steps: 1,
                        actions_executed: 1,
                        actions_skipped: 0,
                        confirmations_asked: 0,
                        duration_seconds: 0.5,
                    });
                }
                Command::Quit => break,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn a_watcher_stays_connected_after_its_status_reply() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ctl.sock");
        let (commands, rx) = mpsc::channel(16);
        let (updates, _) = broadcast::channel(64);
        let server_path = path.clone();
        let (server_commands, server_updates) = (commands.clone(), updates.subscribe());
        let server =
            tokio::spawn(async move { serve(&server_path, server_commands, server_updates).await });
        let session = tokio::spawn(fake_session(rx, updates));

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while !path.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let stream = UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"{\"cmd\":\"watch\"}\n").await.unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(first.contains("\"event\":\"status\""), "{first}");

        // Same connection: a task, then its messages arrive without reconnecting.
        write
            .write_all(b"{\"cmd\":\"run\",\"text\":\"open it\"}\n")
            .await
            .unwrap();
        let mut seen = String::new();
        for _ in 0..2 {
            let line = tokio::time::timeout(Duration::from_secs(2), lines.next_line())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            seen.push_str(&line);
        }
        assert!(seen.contains("\"speaker\":\"user\""), "{seen}");
        assert!(seen.contains("\"event\":\"done\""), "{seen}");

        // A one-shot status request still ends with the server hanging up.
        let one = UnixStream::connect(&path).await.unwrap();
        let (read, mut write) = one.into_split();
        write.write_all(b"{\"cmd\":\"status\"}\n").await.unwrap();
        let mut lines = BufReader::new(read).lines();
        assert!(lines.next_line().await.unwrap().is_some());
        assert_eq!(lines.next_line().await.unwrap(), None);

        commands.send(Command::Quit).await.unwrap();
        server.abort();
        session.await.unwrap();
    }
}
