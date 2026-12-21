//! A long-running session: owns the desktop connection, runs tasks one after
//! another, keeps the conversation for follow-ups, and relays commands.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use wingsuit_core::agent::{Agent, AgentSettings, TaskReport, UserEvent};
use wingsuit_core::audit::Audit;
use wingsuit_core::guard::Guard;
use wingsuit_core::platform::Platform;
use wingsuit_core::platform::PlatformEvent;
use wingsuit_core::policy::Policy;
use wingsuit_core::provenance::Request;
use wingsuit_core::provider::{ChatMessage, ChatProvider};

use crate::ipc::{Command, Update};

/// Everything a session needs.
pub struct SessionParts {
    pub platform: Arc<dyn Platform>,
    pub provider: Arc<dyn ChatProvider>,
    pub guard: Option<Arc<dyn Guard>>,
    pub policy: Policy,
    pub audit: Audit,
    pub settings: AgentSettings,
}

struct Running {
    handle: JoinHandle<TaskReport>,
    events: mpsc::Sender<UserEvent>,
    started: Instant,
}

/// Runs the session until Quit or until the command channel closes.
pub async fn serve(
    parts: SessionParts,
    mut commands: mpsc::Receiver<Command>,
    updates: broadcast::Sender<Update>,
) -> anyhow::Result<()> {
    let SessionParts {
        platform,
        provider,
        guard,
        policy,
        audit,
        settings,
    } = parts;
    let mut history: Vec<ChatMessage> = Vec::new();
    let mut running: Option<Running> = None;
    let mut paused = false;
    let mut ticker = tokio::time::interval(Duration::from_millis(100));

    let start = |history: Vec<ChatMessage>,
                 text: String,
                 source: wingsuit_core::provenance::Source|
     -> (JoinHandle<TaskReport>, mpsc::Sender<UserEvent>) {
        let (tx, rx) = mpsc::channel(32);
        let mut agent = Agent::new(
            Arc::clone(&platform),
            Arc::clone(&provider),
            policy.clone(),
            audit.clone(),
            rx,
        )
        .with_settings(settings.clone());
        if let Some(g) = &guard {
            agent = agent.with_model_guard(Arc::clone(g));
        }
        let handle = tokio::spawn(async move {
            agent
                .run_with_history(Request { text, source }, history)
                .await
        });
        (handle, tx)
    };

    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let cmd = match cmd {
                    Some(c) => c,
                    None => break,
                };
                match (cmd, &running) {
                    (Command::Quit, _) => break,
                    (Command::Status, _) => { let _ = updates.send(status(&platform, running.as_ref(), paused)); }
                    (Command::Run { text, source }, None) => {
                        let (handle, events) = start(std::mem::take(&mut history), text, source.into());
                        running = Some(Running { handle, events, started: Instant::now() });
                        paused = false;
                    }
                    (Command::Run { text, source } | Command::Steer { text, source }, Some(run)) => {
                        let _ = run.events.send(UserEvent::Steer { text, source: source.into() }).await;
                    }
                    (Command::Stop, Some(run)) => { let _ = run.events.send(UserEvent::Stop).await; }
                    (Command::Stop, None) => { let _ = updates.send(Update::Log { message: "nothing is running".into() }); }
                    (Command::Pause, Some(run)) => { let _ = run.events.send(UserEvent::Pause).await; paused = true; }
                    (Command::Resume, Some(run)) => { let _ = run.events.send(UserEvent::Resume).await; paused = false; }
                    (Command::Steer { .. }, None) => { let _ = updates.send(Update::Log { message: "nothing is running; use run".into() }); }
                    (Command::Pause, None) | (Command::Resume, None) => {}
                }
            }
            _ = ticker.tick(), if running.is_some() => {
                for event in platform_events(&platform) {
                    let Some(run) = &running else { break };
                    match event {
                        PlatformEvent::Stop => { let _ = run.events.send(UserEvent::Stop).await; }
                        PlatformEvent::TogglePause => {
                            let ev = if paused { UserEvent::Resume } else { UserEvent::Pause };
                            paused = !paused;
                            let _ = run.events.send(ev).await;
                        }
                        PlatformEvent::OverlayFailed(e) => { let _ = updates.send(Update::Log { message: format!("overlay problem: {e}") }); }
                    }
                }
                let _ = updates.send(status(&platform, running.as_ref(), paused));
                if !running.as_ref().is_some_and(|r| r.handle.is_finished()) {
                    continue;
                }
                let Some(done) = running.take() else { continue };
                let report = match done.handle.await {
                    Ok(report) => report,
                    Err(e) => {
                        let _ = updates.send(Update::Log { message: format!("task crashed: {e}") });
                        TaskReport::default()
                    }
                };
                let outcome = report.stop.as_ref().map(|s| s.describe()).unwrap_or_else(|| "no result".into());
                let _ = updates.send(Update::Log { message: report.summary() });
                let _ = updates.send(Update::Done {
                    outcome,
                    steps: report.steps,
                    actions_executed: report.actions_executed,
                    actions_skipped: report.actions_skipped,
                    confirmations_asked: report.confirmations_asked,
                    duration_seconds: report.duration.as_secs_f64(),
                });
                history = report.history;
                running = None;
                paused = false;
            }
        }
    }
    if let Some(run) = running {
        run.handle.abort();
    }
    Ok(())
}

fn status(platform: &Arc<dyn Platform>, running: Option<&Running>, paused: bool) -> Update {
    let view = platform.last_view();
    Update::Status {
        state: if running.is_some() {
            view.state.label().to_string()
        } else {
            "idle".into()
        },
        headline: if running.is_some() {
            view.headline.clone()
        } else {
            String::new()
        },
        step: view.meter.step,
        max_steps: view.meter.max_steps,
        elapsed_seconds: running.map(|r| r.started.elapsed().as_secs()).unwrap_or(0),
        paused,
    }
}

/// Platform events, mapped to what the session understands.
fn platform_events(platform: &Arc<dyn Platform>) -> Vec<PlatformEvent> {
    platform.poll_events()
}
