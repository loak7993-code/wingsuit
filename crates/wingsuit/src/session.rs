//! A long-running session: owns the desktop connection, runs tasks one after
//! another, keeps the conversation for follow-ups, and relays commands.

use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use wingsuit_core::agent::{Agent, AgentEvent, AgentSettings, TaskReport, UserEvent};
use wingsuit_core::audit::Audit;
use wingsuit_core::guard::Guard;
use wingsuit_core::ipc::{ConfirmInfo, MessageEnd, Speaker, StreamInfo, Update};
use wingsuit_core::platform::Platform;
use wingsuit_core::platform::PlatformEvent;
use wingsuit_core::policy::Policy;
use wingsuit_core::provenance::Request;
use wingsuit_core::provider::{ChatMessage, ChatProvider};
use wingsuit_core::ui::State as OverlayState;

use crate::ipc::{Command, Voice};

/// Everything a session needs.
pub struct SessionParts {
    pub platform: Arc<dyn Platform>,
    pub provider: Arc<dyn ChatProvider>,
    pub guard: Option<Arc<dyn Guard>>,
    /// The front desk: sorts messages into tasks and conversation.
    pub router: Option<Arc<dyn ChatProvider>>,
    pub policy: Policy,
    pub audit: Audit,
    pub settings: AgentSettings,
}

struct Running {
    handle: JoinHandle<TaskReport>,
    events: mpsc::Sender<UserEvent>,
    /// What the agent says out loud, for the chat transcript.
    says: Option<mpsc::Receiver<AgentEvent>>,
    started: Instant,
    /// Where the stream loop is, when it has said.
    progress: Option<wingsuit_core::agent::Progress>,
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
        router,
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
     -> (
        JoinHandle<TaskReport>,
        mpsc::Sender<UserEvent>,
        mpsc::Receiver<AgentEvent>,
    ) {
        let (tx, rx) = mpsc::channel(32);
        let (say_tx, say_rx) = mpsc::channel(64);
        let mut agent = Agent::new(
            Arc::clone(&platform),
            Arc::clone(&provider),
            policy.clone(),
            audit.clone(),
            rx,
        )
        .with_events(say_tx)
        .with_settings(settings.clone());
        if let Some(g) = &guard {
            agent = agent.with_model_guard(Arc::clone(g));
        }
        let handle = tokio::spawn(async move {
            agent
                .run_with_history(Request { text, source }, history)
                .await
        });
        (handle, tx, say_rx)
    };

    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let cmd = match cmd {
                    Some(c) => c,
                    None => break,
                };
                let Some(run) = running.as_mut() else {
                    match cmd {
                        Command::Quit => break,
                        Command::Status | Command::Watch => { let _ = updates.send(status(&platform, None, paused).await); }
                        Command::Run { text, source } | Command::Steer { text, source } => {
                            // Nothing to steer yet: a message to an idle session starts a task.
                            let _ = updates.send(Update::Message { speaker: Speaker::User, text: text.clone(), final_line: false, end: None });
                            // Conversation never reaches the desktop: no screenshot, no cloud
                            // call. Only typed messages are sorted.
                            if source == Voice::Operator
                                && let Some(front_desk) = &router
                                && let Some(wingsuit_core::router::Route::Chat(reply)) = wingsuit_core::router::route(front_desk.as_ref(), &text).await
                            {
                                let _ = updates.send(Update::Message { speaker: Speaker::Agent, text: reply, final_line: true, end: Some(MessageEnd::Done) });
                                let _ = updates.send(Update::Done { outcome: "answered".into(), steps: 0, actions_executed: 0, actions_skipped: 0, confirmations_asked: 0, duration_seconds: 0.0 });
                                continue;
                            }
                            let (handle, events, says) = start(std::mem::take(&mut history), text, source.into());
                            running = Some(Running {
                                handle,
                                events,
                                says: Some(says),
                                started: Instant::now(),
                                progress: None,
                            });
                            paused = false;
                        }
                        Command::Stop => { let _ = updates.send(Update::Log { message: "nothing is running".into(), detail: false }); }
                        Command::Confirm { .. } => { let _ = updates.send(Update::Log { message: "nothing is waiting for an answer".into(), detail: false }); }
                        Command::Pause | Command::Resume => {}
                    }
                    continue;
                };
                match cmd {
                    Command::Quit => break,
                    Command::Status | Command::Watch => { let _ = updates.send(status(&platform, running.as_ref(), paused).await); }
                    Command::Run { text, source } | Command::Steer { text, source } => {
                        let _ = updates.send(Update::Message { speaker: Speaker::User, text: text.clone(), final_line: false, end: None });
                        let _ = run.events.send(UserEvent::Steer { text, source: source.into() }).await;
                    }
                    Command::Stop => { let _ = run.events.send(UserEvent::Stop).await; }
                    Command::Pause => { let _ = run.events.send(UserEvent::Pause).await; paused = true; }
                    Command::Resume => { let _ = run.events.send(UserEvent::Resume).await; paused = false; }
                    Command::Confirm { choice } => {
                        if platform.answer(choice) {
                            // Take the card off the overlay; the agent's next view replaces this.
                            let mut view = platform.last_view();
                            view.confirm = None;
                            view.state = OverlayState::Thinking;
                            view.headline = format!("{}: continuing", choice.label());
                            let _ = platform.show(&view).await;
                        } else {
                            let _ = updates.send(Update::Log { message: "nothing is waiting for an answer".into(), detail: false });
                        }
                    }
                }
            }
            said = next_say(running.as_mut()), if running.is_some() => {
                match said {
                    Some(AgentEvent::Progress(p)) => { if let Some(run) = running.as_mut() { run.progress = Some(p); } }
                    Some(line) => { if let Some(update) = transcript_line(line) { let _ = updates.send(update); } }
                    // The agent is gone and its channel closed: stop asking, or the loop would spin.
                    None => { if let Some(run) = running.as_mut() { run.says = None; } }
                }
            }
            _ = ticker.tick(), if running.is_some() => {
                for event in platform_events(&platform) {
                    let Some(run) = running.as_mut() else { break };
                    match event {
                        PlatformEvent::Stop => { let _ = run.events.send(UserEvent::Stop).await; }
                        PlatformEvent::TogglePause => {
                            let ev = if paused { UserEvent::Resume } else { UserEvent::Pause };
                            paused = !paused;
                            let _ = run.events.send(ev).await;
                        }
                        PlatformEvent::OverlayFailed(e) => { let _ = updates.send(Update::Log { message: format!("overlay problem: {e}"), detail: false }); }
                    }
                }
                let _ = updates.send(status(&platform, running.as_ref(), paused).await);
                let Some(run) = running.as_mut() else { continue };
                // The agent's last words can still be in the queue when the task ends.
                if let Some(says) = run.says.as_mut() {
                    while let Ok(said) = says.try_recv() {
                        match said {
                            AgentEvent::Progress(p) => run.progress = Some(p),
                            line => {
                                if let Some(update) = transcript_line(line) {
                                    let _ = updates.send(update);
                                }
                            }
                        }
                    }
                }
                if !run.handle.is_finished() {
                    continue;
                }
                let Some(done) = running.take() else { continue };
                let report = match done.handle.await {
                    Ok(report) => report,
                    Err(e) => {
                        let _ = updates.send(Update::Log { message: format!("task crashed: {e}"), detail: false });
                        TaskReport::default()
                    }
                };
                let outcome = report.stop.as_ref().map(|s| s.describe()).unwrap_or_else(|| "no result".into());
                let _ = updates.send(Update::Log { message: report.summary(), detail: true });
                let _ = updates.send(Update::Done {
                    outcome,
                    steps: report.steps,
                    actions_executed: report.actions_executed,
                    actions_skipped: report.actions_skipped,
                    confirmations_asked: report.confirmations_asked,
                    duration_seconds: report.duration.as_secs_f64(),
                });
                history = report.history;
                paused = false;
            }
        }
    }
    if let Some(run) = running {
        run.handle.abort();
    }
    Ok(())
}

/// The agent's next spoken line, or never when no task runs.
async fn next_say(running: Option<&mut Running>) -> Option<AgentEvent> {
    match running.and_then(|run| run.says.as_mut()) {
        Some(says) => says.recv().await,
        None => std::future::pending().await,
    }
}

/// The transcript line for something the agent said; progress is not said.
fn transcript_line(said: AgentEvent) -> Option<Update> {
    let (text, end) = match said {
        AgentEvent::Say(text) => (text, None),
        AgentEvent::Done(text) => (text, Some(MessageEnd::Done)),
        AgentEvent::Ask(text) => (text, Some(MessageEnd::Asked)),
        AgentEvent::Failed(text) => (text, Some(MessageEnd::Failed)),
        AgentEvent::Progress(_) => return None,
    };
    Some(Update::Message {
        speaker: Speaker::Agent,
        text,
        final_line: end.is_some(),
        end,
    })
}

async fn status(platform: &Arc<dyn Platform>, running: Option<&Running>, paused: bool) -> Update {
    let view = platform.last_view();
    let window = platform
        .focused_window()
        .await
        .map(|w| w.label())
        .unwrap_or_default();
    Update::Status {
        window,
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
        step: if running.is_some() {
            view.meter.step
        } else {
            0
        },
        max_steps: if running.is_some() {
            view.meter.max_steps
        } else {
            0
        },
        elapsed_seconds: running.map(|r| r.started.elapsed().as_secs()).unwrap_or(0),
        paused,
        confirm: view.confirm.as_ref().map(ConfirmInfo::from),
        stream: running.and_then(|r| r.progress).map(StreamInfo::from),
    }
}

/// Platform events, mapped to what the session understands.
fn platform_events(platform: &Arc<dyn Platform>) -> Vec<PlatformEvent> {
    platform.poll_events()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Voice;
    use wingsuit_core::agent::LoopMode;
    use wingsuit_core::ipc::StreamInfo;
    use wingsuit_core::platform::FakePlatform;
    use wingsuit_core::provider::ScriptedProvider;
    use wingsuit_core::ui::ConfirmOption;

    /// Collects updates until one matches, or times out.
    async fn until(
        updates: &mut broadcast::Receiver<Update>,
        done: impl Fn(&Update) -> bool,
    ) -> Vec<Update> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            let update = tokio::time::timeout_at(deadline, updates.recv())
                .await
                .expect("the session went quiet")
                .unwrap();
            let stop = done(&update);
            seen.push(update);
            if stop {
                return seen;
            }
        }
    }

    #[tokio::test]
    async fn the_session_relays_the_conversation_and_guards_answers() {
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (updates_tx, mut updates) = broadcast::channel::<Update>(256);
        let parts = SessionParts {
            platform: Arc::new(FakePlatform::new(320, 200)),
            provider: Arc::new(ScriptedProvider::new([
                r#"{"thought":"look","actions":[{"do":"say","text":"Opening it."}]}"#,
                r#"{"thought":"ok","actions":[{"do":"done","summary":"All set"}]}"#,
            ])),
            guard: None,
            router: None,
            policy: Policy::default(),
            audit: Audit::disabled(),
            settings: AgentSettings::default(),
        };
        let serve = tokio::spawn(serve(parts, cmd_rx, updates_tx.clone()));
        cmd_tx
            .send(Command::Run {
                text: "open it".into(),
                source: Voice::Operator,
            })
            .await
            .unwrap();
        let seen = until(&mut updates, |u| matches!(u, Update::Done { .. })).await;
        let said: Vec<(Speaker, String)> = seen
            .iter()
            .filter_map(|u| match u {
                Update::Message { speaker, text, .. } => Some((*speaker, text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            vec![
                (Speaker::User, "open it".into()),
                (Speaker::Agent, "Opening it.".into()),
                (Speaker::Agent, "All set".into()),
            ]
        );
        assert!(
            seen.iter()
                .any(|u| matches!(u, Update::Done { steps: 2, .. }))
        );

        // Nothing is waiting: an answer is refused in words, not dropped.
        cmd_tx
            .send(Command::Confirm {
                choice: ConfirmOption::Approve,
            })
            .await
            .unwrap();
        let seen = until(&mut updates, |u| matches!(u, Update::Log { .. })).await;
        assert!(matches!(
            seen.last(),
            Some(Update::Log { message, .. }) if message.contains("nothing is waiting")
        ));

        cmd_tx.send(Command::Quit).await.unwrap();
        serve.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_steer_reaches_a_running_plan_and_the_next_plan_carries_it() {
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (updates_tx, mut updates) = broadcast::channel::<Update>(256);
        let platform = Arc::new(FakePlatform::new(320, 200));
        let provider = Arc::new(ScriptedProvider::new([
            r#"{"actions":[{"do":"click","x":10,"y":10},{"do":"wait","ms":600},{"do":"click","x":40,"y":40},{"do":"click","x":80,"y":80}]}"#,
            r#"{"actions":[{"do":"done","summary":"steered"}]}"#,
        ]));
        let mut policy = Policy::default();
        policy.speed = wingsuit_core::policy::Speed::Fast;
        let parts = SessionParts {
            platform: Arc::clone(&platform) as Arc<dyn Platform>,
            provider: Arc::clone(&provider) as Arc<dyn wingsuit_core::provider::ChatProvider>,
            guard: None,
            router: None,
            policy,
            audit: Audit::disabled(),
            settings: AgentSettings {
                r#loop: LoopMode::Stream,
                ..AgentSettings::default()
            },
        };
        let serve = tokio::spawn(serve(parts, cmd_rx, updates_tx.clone()));
        cmd_tx
            .send(Command::Run {
                text: "open the menu".into(),
                source: Voice::Operator,
            })
            .await
            .unwrap();
        // The status says where the plan is while it runs: three actions left
        // means the plan is in its wait, with two clicks still queued.
        let seen = until(&mut updates, |u| {
            matches!(u, Update::Status { stream: Some(s), .. } if s.phase == "acting" && s.queued == 3)
        })
        .await;
        assert!(
            seen.iter().any(|u| matches!(u,
                Update::Status { stream: Some(StreamInfo { phase, queued: 3, plan: 4, .. }), .. }
                if phase == "acting")),
            "{seen:?}"
        );
        cmd_tx
            .send(Command::Steer {
                text: "skip the last one".into(),
                source: Voice::Operator,
            })
            .await
            .unwrap();
        let seen = until(&mut updates, |u| matches!(u, Update::Done { .. })).await;
        assert!(
            matches!(seen.last(), Some(Update::Done { steps: 2, .. })),
            "the planner was asked again: {seen:?}"
        );
        assert_eq!(
            platform.actions().len(),
            1,
            "the rest of the plan was dropped: {:?}",
            platform.actions()
        );
        let second: String = provider.requests()[1]
            .messages
            .iter()
            .map(|m| m.text_only())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(second.contains("skip the last one"), "{second}");
        cmd_tx.send(Command::Quit).await.unwrap();
        serve.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn conversation_is_answered_by_the_front_desk_without_a_task() {
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (updates_tx, mut updates) = broadcast::channel::<Update>(256);
        let platform = Arc::new(FakePlatform::new(320, 200));
        let parts = SessionParts {
            platform: platform.clone(),
            provider: Arc::new(ScriptedProvider::new(["unused"])),
            guard: None,
            // The front desk says chat once, then task.
            router: Some(Arc::new(ScriptedProvider::new([
                r#"{"kind": "chat", "reply": "Hi! What would you like me to do?"}"#,
                r#"{"kind": "task"}"#,
            ]))),
            policy: Policy::default(),
            audit: Audit::disabled(),
            settings: AgentSettings::default(),
        };
        let serve = tokio::spawn(serve(parts, cmd_rx, updates_tx.clone()));
        cmd_tx
            .send(Command::Run {
                text: "hiiiii".into(),
                source: Voice::Operator,
            })
            .await
            .unwrap();
        let seen = until(&mut updates, |u| matches!(u, Update::Done { .. })).await;
        assert!(matches!(seen.last(), Some(Update::Done { steps: 0, .. })));
        let said: Vec<(Speaker, String, Option<MessageEnd>)> = seen
            .iter()
            .filter_map(|u| match u {
                Update::Message {
                    speaker, text, end, ..
                } => Some((*speaker, text.clone(), *end)),
                _ => None,
            })
            .collect();
        assert_eq!(
            said,
            vec![
                (Speaker::User, "hiiiii".into(), None),
                (
                    Speaker::Agent,
                    "Hi! What would you like me to do?".into(),
                    Some(MessageEnd::Done)
                ),
            ]
        );
        // Nothing was looked at or done on the desktop.
        assert!(platform.actions().is_empty());

        // A task still starts a task.
        cmd_tx
            .send(Command::Run {
                text: "open the menu".into(),
                source: Voice::Operator,
            })
            .await
            .unwrap();
        until(
            &mut updates,
            |u| matches!(u, Update::Status { state, .. } if state != "idle"),
        )
        .await;
        cmd_tx.send(Command::Quit).await.unwrap();
        serve.await.unwrap().unwrap();
    }
}
