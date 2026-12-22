//! The agent loop: see, think, check, ask, act, observe.
//!
//! Two loops share everything that keeps a task safe. Both start a step the
//! same way (events, focus policy, budget), review what the model proposed
//! once, and run every action through the same risk classification and gates.
//! They differ in how they see and how fast they act:
//!
//! - `stream` (the default, `Agent::stream_loop`): the planner answers with a
//!   short plan from a frame that was already masked and cropped by the time
//!   it arrived; the plan is reviewed once and an interruptible executor runs
//!   it action by action against a continuous ring of frames, re-locating each
//!   target on the CPU, checking the policy filter right before every input,
//!   and dropping the rest of the plan the moment the operator steers, stops,
//!   takes the pointer, or the screen is not what was planned for.
//! - `turn` (`Agent::one_step`): one look and one model call per step, each
//!   action checked against a frame captured for it. The fallback, and the
//!   baseline for the benchmark.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::action::{Action, Risk, parse_step};
use crate::audit::{Audit, ScreenshotPolicy};
use crate::budget::Budget;
use crate::frame::{Frame, ImageFormat, Point, Rect, ViewGeom, WindowInfo};
use crate::guard::{self, Decision, Guard, GuardInput, GuardReport};
use crate::platform::Platform;
use crate::policy::{GuardMode, Limits, Mode, Policy, Query, Scope, Verdict};
use crate::privacy;
use crate::prompt;
use crate::provenance::{Request, Source};
use crate::provider::{
    ChatMessage, ChatProvider, ChatRequest, ContentPart, Role, Usage, frame_to_part,
};
use crate::ui::{Annotation, ConfirmCard, ConfirmOption, Meter, OverlayView, State};

mod stream;

pub use stream::{MAX_PLAN_ACTIONS, Reason};

/// Which loop runs a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LoopMode {
    /// A plan per model call, reviewed once, run by the interruptible executor.
    #[default]
    Stream,
    /// One look and one model call per step.
    Turn,
}

/// Instructions from the operator or the session while a task runs.
#[derive(Debug, Clone, PartialEq)]
pub enum UserEvent {
    Stop,
    Pause,
    Resume,
    ExtendBudget { steps: u32, seconds: u64, cost: f64 },
    Steer { text: String, source: Source },
}

/// Where the agent is between looking and doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Planning,
    Acting,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Phase::Planning => "planning",
            Phase::Acting => "acting",
        }
    }
}

/// How far the current plan has got. `queued` counts the actions still to
/// run, the one being checked included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub queued: usize,
    pub plan: usize,
}

/// What the agent says out loud, for chat windows and transcripts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentEvent {
    /// A progress line from the agent.
    Say(String),
    /// The agent needs an answer.
    Ask(String),
    /// The task finished.
    Done(String),
    /// The task stopped without finishing.
    Failed(String),
    /// Where the stream loop is; no words in it, for a window to show.
    Progress(Progress),
}
/// Why a task ended.
#[derive(Debug, Clone, PartialEq)]
pub enum StopReason {
    Done(String),
    Asked(String),
    Stopped,
    Denied(String),
    Blocked(String),
    Budget(String),
    InvalidOutput(String),
    Provider(String),
    Platform(String),
    /// Nothing more could be written to the audit trail. The task stops
    /// rather than act unrecorded.
    Audit(String),
}

impl StopReason {
    pub fn is_success(&self) -> bool {
        matches!(self, StopReason::Done(_) | StopReason::Asked(_))
    }

    pub fn describe(&self) -> String {
        match self {
            StopReason::Done(s) => format!("done: {s}"),
            StopReason::Audit(w) => {
                format!("stopped, the audit trail could not be written: {w}")
            }
            StopReason::Asked(q) => format!("asked: {q}"),
            StopReason::Stopped => "stopped by the operator".into(),
            StopReason::Denied(w) => format!("denied by policy: {w}"),
            StopReason::Blocked(w) => format!("blocked by the safety review: {w}"),
            StopReason::Budget(w) => format!("budget reached: {w}"),
            StopReason::InvalidOutput(w) => format!("the model's output was unusable: {w}"),
            StopReason::Provider(w) => format!("model provider failed: {w}"),
            StopReason::Platform(w) => format!("desktop backend failed: {w}"),
        }
    }
}

/// What happened during a task.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TaskReport {
    pub stop: Option<StopReason>,
    pub steps: u32,
    pub actions_executed: u32,
    pub actions_skipped: u32,
    pub confirmations_asked: u32,
    pub confirmations_denied: u32,
    pub guard_blocks: u32,
    pub frames_sent: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Present only when the provider has prices configured.
    pub cost: Option<f64>,
    pub duration: Duration,
    pub model_time: Duration,
    /// The conversation, for follow-up tasks.
    pub history: Vec<ChatMessage>,
    /// Plans the executor left early (stream loop).
    pub flushes: u32,
    /// Clicks that landed where the target had moved to (stream loop).
    pub relocations: u32,
    /// Plans made on an earlier screenshot because nothing on screen changed.
    pub frames_reused: u32,
    /// Replies the model gave, reviewed or not.
    pub model_calls: u32,
}

impl TaskReport {
    pub fn summary(&self) -> String {
        let mut out = Vec::new();
        out.push(
            self.stop
                .as_ref()
                .map(|s| s.describe())
                .unwrap_or_else(|| "no result".into()),
        );
        out.push(format!(
            "  steps {}, actions {} run / {} skipped, confirmations {} ({} denied), review blocks {}",
            self.steps, self.actions_executed, self.actions_skipped, self.confirmations_asked, self.confirmations_denied, self.guard_blocks
        ));
        let cost = match self.cost {
            Some(c) => format!("${c:.4}"),
            None => "cost unknown (no prices configured)".to_string(),
        };
        let overhead = self.duration.saturating_sub(self.model_time);
        out.push(format!(
            "  frames {}, tokens {} in / {} out, {}, {:.1} s (model {:.1} s, wingsuit {:.1} s)",
            self.frames_sent,
            self.input_tokens,
            self.output_tokens,
            cost,
            self.duration.as_secs_f64(),
            self.model_time.as_secs_f64(),
            overhead.as_secs_f64()
        ));
        if self.flushes + self.relocations + self.frames_reused > 0 {
            out.push(format!(
                "  stream: {} actions relocated, {} plans cut short, {} screenshots reused",
                self.relocations, self.flushes, self.frames_reused
            ));
        }
        out.join(
            "
",
        )
    }
}

/// Tuning that is not policy: image sizes, formats, history depth and the
/// pace of the frame stream.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentSettings {
    pub max_image_width: u32,
    pub image_format: ImageFormat,
    pub image_quality: u8,
    pub history_images: usize,
    pub scope: Scope,
    pub mask_other_windows: bool,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    pub r#loop: LoopMode,
    /// How many frames a second the stream loop transforms at most.
    pub frames_per_second: u32,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_image_width: 1280,
            image_format: ImageFormat::Jpeg,
            image_quality: 82,
            history_images: 4,
            scope: Scope::ActiveWindow,
            mask_other_windows: true,
            max_tokens: 1200,
            temperature: Some(0.2),
            r#loop: LoopMode::Stream,
            frames_per_second: 30,
        }
    }
}

enum Flow {
    Continue,
    Finish(StopReason),
}

enum Abort {
    Stale,
    UserTookOver,
    Focus(String),
    Failed(String),
    Stop(StopReason),
}

/// The top of a step, once events, focus, pauses and the budget are settled.
enum Start {
    Go(WindowInfo),
    Again,
    Finish(StopReason),
}

struct Run {
    started: Instant,
    report: TaskReport,
    task: String,
    steering: Vec<String>,
    source: Source,
    conversation: Vec<ChatMessage>,
    budget: Budget,
    approved: HashSet<Risk>,
    step_mode: bool,
    last_seq: u64,
    /// The stream loop's frame counters: the last ring entry looked at, and
    /// the one the last screenshot sent to the model came from.
    frame_seq: u64,
    sent: Option<Arc<crate::ring::Entry>>,
    last_pointer: Option<Point>,
    last_action_at: Option<Instant>,
    said: Option<String>,
    /// The agent's latest spoken line, shown as a chat bubble on the overlay.
    bubble: Option<String>,
    annotations: Vec<Annotation>,
    target: Option<String>,
    pending: VecDeque<UserEvent>,
    events_closed: bool,
    /// Instructions admitted since the task began, and pauses taken. A step
    /// or a plan compares these with what it started with.
    steers: u32,
    pauses: u32,
    parse_failures: u32,
    provider_failures: u32,
    blocks_in_row: u32,
    denials: u32,
    action_errors: u32,
    stale_streak: u32,
    has_pricing: bool,
}
impl Run {
    fn new(request: &Request, limits: Limits) -> Self {
        Self {
            started: Instant::now(),
            report: TaskReport::default(),
            task: request.text.trim().to_string(),
            steering: Vec::new(),
            source: request.source.clone(),
            conversation: Vec::new(),
            budget: Budget::new(limits),
            approved: HashSet::new(),
            step_mode: false,
            last_seq: 0,
            frame_seq: 0,
            sent: None,
            last_pointer: None,
            last_action_at: None,
            said: None,
            bubble: None,
            annotations: Vec::new(),
            target: None,
            pending: VecDeque::new(),
            events_closed: false,
            steers: 0,
            pauses: 0,
            parse_failures: 0,
            provider_failures: 0,
            blocks_in_row: 0,
            denials: 0,
            action_errors: 0,
            stale_streak: 0,
            has_pricing: false,
        }
    }

    fn view(
        &self,
        state: State,
        headline: impl Into<String>,
        detail: Option<String>,
    ) -> OverlayView {
        OverlayView {
            state,
            headline: headline.into(),
            detail,
            bubble: self.bubble.clone(),
            annotations: self.annotations.clone(),
            confirm: None,
            meter: Meter {
                step: self.budget.steps(),
                max_steps: self.budget.max_steps(),
                elapsed_seconds: self.budget.elapsed().as_secs(),
                tokens: self.report.input_tokens + self.report.output_tokens,
                cost: if self.has_pricing {
                    Some(self.budget.cost())
                } else {
                    None
                },
            },
            target: self.target.clone(),
        }
    }

    fn usage_line(&self) -> String {
        let cost = if self.has_pricing {
            format!(", ${:.4}", self.budget.cost())
        } else {
            String::new()
        };
        format!(
            "{} steps, {} s, {} tokens{}",
            self.budget.steps(),
            self.budget.elapsed().as_secs(),
            self.report.input_tokens + self.report.output_tokens,
            cost
        )
    }

    /// Keeps only the newest screenshots in the conversation to bound the prompt.
    fn trim_history(&mut self, keep: usize) {
        let mut images = 0;
        for msg in self.conversation.iter_mut().rev() {
            let count = msg
                .content
                .iter()
                .filter(|p| matches!(p, ContentPart::Image { .. }))
                .count();
            if images + count > keep {
                msg.drop_images();
            }
            images += count;
        }
    }

    fn note(&mut self, text: impl Into<String>) {
        self.conversation
            .push(ChatMessage::text(Role::User, text.into()));
    }

    fn add_usage(&mut self, usage: Usage) {
        self.report.input_tokens += usage.input_tokens;
        self.report.output_tokens += usage.output_tokens;
    }
}

/// One task on one desktop.
pub struct Agent {
    platform: Arc<dyn Platform>,
    provider: Arc<dyn ChatProvider>,
    model_guard: Option<Arc<dyn Guard>>,
    heuristics: guard::HeuristicGuard,
    policy: Policy,
    audit: Audit,
    events: mpsc::Receiver<UserEvent>,
    say_tx: Option<mpsc::Sender<AgentEvent>>,
    settings: AgentSettings,
    /// Set when a record could not be written. The task then ends before its
    /// next action: an agent that cannot be audited does not act.
    audit_failed: Option<String>,
}

impl Agent {
    pub fn new(
        platform: Arc<dyn Platform>,
        provider: Arc<dyn ChatProvider>,
        policy: Policy,
        audit: Audit,
        events: mpsc::Receiver<UserEvent>,
    ) -> Self {
        Self {
            platform,
            provider,
            model_guard: None,
            heuristics: guard::HeuristicGuard::default(),
            policy,
            audit,
            events,
            say_tx: None,
            settings: AgentSettings::default(),
            audit_failed: None,
        }
    }

    /// Which loop runs the task.
    pub fn with_loop(mut self, mode: LoopMode) -> Self {
        self.settings.r#loop = mode;
        self
    }

    /// Where the agent's spoken lines go, for chat windows.
    pub fn with_events(mut self, events: mpsc::Sender<AgentEvent>) -> Self {
        self.say_tx = Some(events);
        self
    }

    fn say(&self, event: AgentEvent) {
        if let Some(tx) = &self.say_tx {
            let _ = tx.try_send(event);
        }
    }

    fn progress(&self, phase: Phase, queued: usize, plan: usize) {
        self.say(AgentEvent::Progress(Progress {
            phase,
            queued,
            plan,
        }));
    }

    pub fn with_model_guard(mut self, guard: Arc<dyn Guard>) -> Self {
        self.model_guard = Some(guard);
        self
    }

    pub fn with_settings(mut self, settings: AgentSettings) -> Self {
        self.settings = settings;
        self
    }

    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    pub async fn run(self, request: Request) -> TaskReport {
        self.run_with_history(request, Vec::new()).await
    }

    /// Runs a task. With a history from an earlier report, the request continues that conversation.
    pub async fn run_with_history(
        mut self,
        request: Request,
        history: Vec<ChatMessage>,
    ) -> TaskReport {
        let cloud = self
            .provider
            .endpoint()
            .is_some_and(|e| !crate::provider::is_local_endpoint(e));
        let host = self.provider.endpoint().and_then(crate::provider::host_of);
        let mut run = Run::new(&request, self.policy.limits.clone());
        run.step_mode = self.policy.step_mode;
        run.has_pricing = self.provider.pricing().is_some();
        if let Err(reason) = self.policy.admit(&request, cloud, host.as_deref()) {
            return self.finish(&mut run, StopReason::Denied(reason)).await;
        }
        self.record("task_start", &serde_json::json!({ "request": run.task, "source": request.source, "provider": self.provider.name(), "policy": crate::policy::fingerprint(&self.policy), "loop": self.settings.r#loop }));
        if history.is_empty() {
            run.conversation
                .push(ChatMessage::text(Role::User, format!("TASK: {}", run.task)));
        } else {
            run.conversation = history;
            run.conversation.push(ChatMessage::text(
                Role::User,
                format!("OPERATOR: {}", run.task),
            ));
        }
        let view = run.view(State::Thinking, "Starting", None);
        let _ = self.platform.show(&view).await;
        let stop = match self.settings.r#loop {
            LoopMode::Stream => self.stream_loop(&mut run).await,
            LoopMode::Turn => loop {
                match self.one_step(&mut run).await {
                    Flow::Continue => continue,
                    Flow::Finish(stop) => break stop,
                }
            },
        };
        self.finish(&mut run, stop).await
    }

    fn record(&mut self, kind: &str, data: &impl serde::Serialize) {
        if let Err(e) = self.audit.record(kind, data)
            && self.audit_failed.is_none()
        {
            tracing::error!(error = %e, record = kind, "audit write failed; the task stops");
            self.audit_failed = Some(format!("{kind}: {e}"));
        }
    }

    fn audit_stopped(&self) -> Option<StopReason> {
        self.audit_failed.clone().map(StopReason::Audit)
    }

    async fn recv(&mut self, run: &mut Run) -> Option<UserEvent> {
        if run.events_closed {
            return None;
        }
        let ev = self.events.recv().await;
        if ev.is_none() {
            run.events_closed = true;
        }
        ev
    }

    fn poll(&mut self, run: &mut Run) -> Option<UserEvent> {
        if run.events_closed {
            return None;
        }
        match self.events.try_recv() {
            Ok(ev) => Some(ev),
            Err(mpsc::error::TryRecvError::Empty) => None,
            Err(mpsc::error::TryRecvError::Disconnected) => {
                run.events_closed = true;
                None
            }
        }
    }
    /// Applies one event. 'Err' means the task must end now.
    async fn handle(&mut self, run: &mut Run, ev: UserEvent) -> Result<(), StopReason> {
        match ev {
            UserEvent::Stop => Err(StopReason::Stopped),
            UserEvent::Pause => {
                run.pauses += 1;
                Box::pin(self.pause(
                    run,
                    "Paused",
                    "Paused by the operator. Choose Resume on the overlay to continue.",
                ))
                .await
            }
            UserEvent::Resume => Ok(()),
            UserEvent::ExtendBudget {
                steps,
                seconds,
                cost,
            } => {
                run.budget.extend_by(steps, seconds, cost);
                self.record("budget_extended", &run.usage_line());
                Ok(())
            }
            UserEvent::Steer { text, source } => {
                if text.trim().is_empty() {
                    return Ok(());
                }
                // A later instruction passes admission too. A voice may steer
                // a running task; what follows is reviewed and gated as
                // untrusted, but the words are not turned away.
                let request = Request {
                    text: text.trim().to_string(),
                    source: source.clone(),
                };
                let endpoint = self.provider.endpoint();
                let cloud = endpoint.is_some_and(|e| !crate::provider::is_local_endpoint(e));
                let host = endpoint.and_then(crate::provider::host_of);
                if let Err(reason) = self.policy.admit_steer(&request, cloud, host.as_deref()) {
                    self.record(
                        "steer_refused",
                        &serde_json::json!({ "source": source, "reason": reason }),
                    );
                    // The words stay out of the conversation; the model only
                    // learns that something was turned away.
                    run.note("A later instruction was refused by policy and was not shown to you. Carry on with the operator's request.");
                    return Ok(());
                }
                self.record(
                    "steer",
                    &serde_json::json!({ "text": text.trim(), "source": source }),
                );
                run.steering.push(text.trim().to_string());
                run.steers += 1;
                run.source = Source::least_trusted(&run.source, &source);
                run.conversation.push(ChatMessage::text(
                    Role::User,
                    format!("{}: {}", source.label().to_uppercase(), text.trim()),
                ));
                Ok(())
            }
        }
    }

    async fn drain(&mut self, run: &mut Run) -> Result<(), StopReason> {
        while let Some(ev) = self.poll(run) {
            self.handle(run, ev).await?;
        }
        Ok(())
    }

    /// Waits, waking every so often to react to events.
    async fn sleep(&mut self, run: &mut Run, total: Duration) -> Result<(), StopReason> {
        let until = Instant::now() + total;
        while Instant::now() < until {
            self.drain(run).await?;
            tokio::time::sleep(
                until
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100)),
            )
            .await;
        }
        Ok(())
    }

    /// Shows the paused state and waits for Resume or Stop.
    async fn pause(
        &mut self,
        run: &mut Run,
        headline: &str,
        detail: &str,
    ) -> Result<(), StopReason> {
        let view = run.view(State::Paused, headline, Some(detail.to_string()));
        let _ = self.platform.show(&view).await;
        self.record(
            "pause",
            &serde_json::json!({ "headline": headline, "detail": detail }),
        );
        loop {
            match self.recv(run).await {
                None => {
                    if run.events_closed {
                        return Ok(());
                    }
                }
                Some(ev) => {
                    let resume = matches!(ev, UserEvent::Resume);
                    self.handle(run, ev).await?;
                    if resume {
                        return Ok(());
                    }
                }
            }
        }
    }

    /// Pauses while an off-limits app has focus; resumes when focus moves on.
    async fn wait_focus_change(
        &mut self,
        run: &mut Run,
        headline: &str,
        reason: &str,
    ) -> Result<(), StopReason> {
        let view = run.view(
            State::Paused,
            headline,
            Some(format!(
                "{reason}. The agent waits until another window has focus."
            )),
        );
        let _ = self.platform.show(&view).await;
        self.record("paused_app", &serde_json::json!({ "reason": reason }));
        loop {
            self.drain(run).await?;
            match self.platform.focused_window().await {
                Ok(w) if self.policy.denied_app(&w).is_none() => return Ok(()),
                Ok(w) => run.target = Some(w.label()),
                Err(_) => {}
            }
            if let Some(ev) = self.recv(run).await {
                self.handle(run, ev).await?;
            } else if run.events_closed {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    }

    /// Shows a card and waits for the operator's choice or a stop.
    async fn confirm(
        &mut self,
        run: &mut Run,
        card: &ConfirmCard,
    ) -> Result<ConfirmOption, StopReason> {
        let mut view = run.view(State::Decision, card.title.clone(), None);
        view.confirm = Some(card.clone());
        let _ = self.platform.show(&view).await;
        self.record("confirm_request", &serde_json::json!({ "title": card.title, "body": card.body, "why": card.why, "step": run.budget.steps() }));
        let platform = Arc::clone(&self.platform);
        let pending = platform.confirm(card);
        tokio::pin!(pending);
        let choice = loop {
            tokio::select! {
                biased;
                ev = async { if run.events_closed { std::future::pending::<()>().await; } self.events.recv().await } => {
                    match ev {
                        Some(UserEvent::Stop) => return Err(StopReason::Stopped),
                        Some(other) => run.pending.push_back(other),
                        None => run.events_closed = true,
                    }
                }
                c = &mut pending => break c.unwrap_or(ConfirmOption::Stop),
            }
        };
        self.record(
            "confirm_answer",
            &serde_json::json!({ "title": card.title, "choice": choice }),
        );
        if matches!(choice, ConfirmOption::Deny | ConfirmOption::Stop) {
            run.report.confirmations_denied += 1;
        }
        self.drain(run).await?;
        // What arrived while the card was up is read now, not after the next
        // model call: a steer or a pause should not wait behind a reply.
        while let Some(ev) = run.pending.pop_front() {
            self.handle(run, ev).await?;
        }
        Ok(choice)
    }

    /// The start of every step, for both loops: events, the audit trail,
    /// wingsuit's own windows stepping aside, the app in focus and the budget.
    async fn start_step(&mut self, run: &mut Run) -> Start {
        if let Err(stop) = self.drain(run).await {
            return Start::Finish(stop);
        }
        if let Some(stop) = self.audit_stopped() {
            return Start::Finish(stop);
        }
        if run.budget.steps() == 0 {
            // wingsuit's own windows step aside as a task starts. The first
            // look waits for them to go, or it would see them blanked out.
            let deadline = Instant::now() + Duration::from_millis(2000);
            while self.platform.own_windows_visible().await && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }

        let window = match self.platform.focused_window().await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(error = %e, "could not read the focused window");
                WindowInfo::unknown()
            }
        };
        run.target = Some(window.label());
        if let Some(reason) = self.policy.denied_app(&window) {
            return match self
                .wait_focus_change(run, &format!("Paused: {}", window.label()), &reason)
                .await
            {
                Ok(()) => Start::Again,
                Err(stop) => Start::Finish(stop),
            };
        }

        if let Some(exhausted) = run.budget.exhausted() {
            let card = ConfirmCard::budget(&exhausted, &run.usage_line());
            self.record("budget", &serde_json::json!({ "exhausted": exhausted.to_string(), "used": run.usage_line() }));
            match self.confirm(run, &card).await {
                Ok(ConfirmOption::Extend) => {
                    run.budget.extend();
                    self.record("budget_extended", &run.usage_line());
                }
                Ok(_) => return Start::Finish(StopReason::Budget(exhausted.to_string())),
                Err(stop) => return Start::Finish(stop),
            }
        }
        Start::Go(window)
    }

    /// The model's request for this step: the rules, then the conversation.
    fn request(&self, run: &Run, system: String) -> ChatRequest {
        ChatRequest {
            messages: std::iter::once(ChatMessage::text(Role::System, system))
                .chain(run.conversation.iter().cloned())
                .collect(),
            max_tokens: Some(self.settings.max_tokens),
            temperature: self.settings.temperature.map(|t| t as f32),
        }
    }

    /// Reviews one step or plan: the built-in rules always, the second model
    /// when policy says so. The more cautious verdict wins.
    async fn review(
        &mut self,
        run: &mut Run,
        window: &WindowInfo,
        step: &crate::action::Step,
        step_no: u32,
    ) -> GuardReport {
        let input = GuardInput {
            request: &run.task,
            steering: &run.steering,
            source: &run.source,
            app: window,
            step,
            step_index: step_no,
        };
        let heuristics = self.heuristics.review(&input).await;
        let heuristics = if self.policy.guard == GuardMode::Off {
            heuristics.without_blocks()
        } else {
            heuristics
        };
        let review = match self.model_guard.as_ref() {
            Some(g)
                if self
                    .policy
                    .wants_model_guard(&heuristics, step, step_no, &run.source) =>
            {
                guard::merge(heuristics, g.review(&input).await)
            }
            _ => heuristics,
        };
        run.add_usage(review.usage);
        run.budget.add_cost(
            self.provider
                .pricing()
                .map(|p| p.cost(&review.usage))
                .unwrap_or(0.0),
        );
        self.record(
            "guard",
            &serde_json::json!({
                "step": step_no,
                "decision": format!("{:?}", review.decision),
                "reviewer": review.reviewer,
                "findings": review.findings,
                "risks": review.risks.iter().map(|(i, r)| serde_json::json!({ "action": i, "risk": r.label() })).collect::<Vec<_>>(),
            }),
        );
        review
    }

    /// Runs one action through advise mode, risk classification and the gates.
    /// The risk is the highest the action's shape, the model's declaration
    /// and the reviewers imply; approval is remembered per risk class.
    async fn clear_action(
        &mut self,
        run: &mut Run,
        ctx: &Context<'_>,
        action: &Action,
        idx: usize,
        notes: &mut Vec<String>,
    ) -> Result<Cleared, StopReason> {
        let Context {
            window,
            step_no,
            review,
            flagged,
            seen,
        } = *ctx;
        if self.policy.mode == Mode::Advise && action.changes_state() {
            run.report.actions_skipped += 1;
            let why = format!(
                "Action {idx} ({}) was not run: the agent is in advise mode. Explain with 'say' and 'annotate' instead.",
                action.describe()
            );
            self.record(
                "decision",
                &serde_json::json!({ "step": step_no, "action": action, "verdict": "advise_mode" }),
            );
            notes.push(why);
            return Ok(Cleared::Skip);
        }

        let mut risk = action.intrinsic_risk();
        if let Some(r) = action.declared_risk() {
            risk = risk.max(r);
        }
        if let Some(r) = review.risk_for(idx) {
            risk = risk.max(r);
        }
        let query = Query {
            risk,
            app: window,
            source: &run.source,
            approved: run.approved.contains(&risk),
            flagged: review.flagged(idx) || flagged,
        };
        match self.policy.evaluate(&query) {
            Verdict::Deny(why) => {
                run.report.actions_skipped += 1;
                run.denials += 1;
                self.record("decision", &serde_json::json!({ "step": step_no, "action": action, "risk": risk.label(), "verdict": "deny", "why": why }));
                notes.push(format!("Action {idx} ({}) was denied by policy: {why}. Do not retry it; use 'ask' if the task cannot continue without it.", action.describe()));
                if run.denials >= 3 {
                    return Ok(Cleared::End(StopReason::Denied(why)));
                }
                Ok(Cleared::Skip)
            }
            Verdict::Ask(why) => {
                run.report.confirmations_asked += 1;
                let remember = run.source.trusted()
                    && matches!(
                        risk,
                        Risk::Edit | Risk::Send | Risk::Purchase | Risk::Delete | Risk::System
                    );
                let card = ConfirmCard::for_risk(risk, action, &run.task, &why, remember);
                if self.audit.screenshots() == ScreenshotPolicy::OnConfirm
                    && let Some(frame) = seen
                {
                    let _ = self.audit.save_frame(frame, step_no, "confirm");
                }
                match self.confirm(run, &card).await {
                    Ok(ConfirmOption::Approve) => {
                        self.record("decision", &serde_json::json!({ "step": step_no, "action": action, "risk": risk.label(), "verdict": "approved" }));
                    }
                    Ok(ConfirmOption::ApproveForTask) => {
                        run.approved.insert(risk);
                        self.record("decision", &serde_json::json!({ "step": step_no, "action": action, "risk": risk.label(), "verdict": "approved_for_task" }));
                    }
                    Ok(_) => {
                        run.report.actions_skipped += 1;
                        run.denials += 1;
                        self.record("decision", &serde_json::json!({ "step": step_no, "action": action, "risk": risk.label(), "verdict": "denied_by_operator" }));
                        notes.push(format!("The operator denied action {idx} ({}). Ask what to change, or continue without it.", action.describe()));
                        if run.denials >= 3 {
                            return Ok(Cleared::End(StopReason::Stopped));
                        }
                        return Ok(Cleared::Skip);
                    }
                    Err(stop) => return Err(stop),
                }
                // The decision could not be recorded: the action does not run.
                if let Some(stop) = self.audit_stopped() {
                    return Ok(Cleared::End(stop));
                }
                Ok(Cleared::Go(risk))
            }
            Verdict::Allow => Ok(Cleared::Go(risk)),
        }
    }

    /// One step of the turn loop.
    async fn one_step(&mut self, run: &mut Run) -> Flow {
        let window = match self.start_step(run).await {
            Start::Go(window) => window,
            Start::Again => return Flow::Continue,
            Start::Finish(stop) => return Flow::Finish(stop),
        };

        let (capture, image, geom) = match self.capture(run, &window).await {
            Ok(parts) => parts,
            Err(e) => {
                run.action_errors += 1;
                tracing::warn!(error = %e, "capture failed");
                if run.action_errors >= 3 {
                    return Flow::Finish(StopReason::Platform(e.to_string()));
                }
                if let Err(stop) = self.sleep(run, Duration::from_millis(500)).await {
                    return Flow::Finish(stop);
                }
                return Flow::Continue;
            }
        };
        let step_no = run.budget.steps() + 1;
        let part = match frame_to_part(
            &image,
            self.settings.image_format,
            self.settings.image_quality,
        ) {
            Ok(part) => part,
            Err(e) => return Flow::Finish(StopReason::Platform(e)),
        };
        run.report.frames_sent += 1;
        if self.audit.screenshots() == ScreenshotPolicy::Always {
            let _ = self.audit.save_frame(&image, step_no, "model");
        }
        let mut message = ChatMessage::text(
            Role::User,
            prompt::step_message(step_no, image.width, image.height, &[]),
        );
        message.content.push(part);
        run.conversation.push(message);
        run.trim_history(self.settings.history_images);

        let view = run.view(State::Thinking, "Thinking", None);
        let _ = self.platform.show(&view).await;

        let request = self.request(
            run,
            prompt::system(
                LoopMode::Turn,
                self.settings.scope,
                image.width,
                image.height,
            ),
        );
        let provider = Arc::clone(&self.provider);
        let pending = provider.chat(&request);
        tokio::pin!(pending);
        let reply = loop {
            tokio::select! {
                biased;
                ev = async { if run.events_closed { std::future::pending::<()>().await; } self.events.recv().await } => {
                    match ev {
                        Some(UserEvent::Stop) => return Flow::Finish(StopReason::Stopped),
                        Some(other) => run.pending.push_back(other),
                        None => run.events_closed = true,
                    }
                }
                r = &mut pending => break r,
            }
        };
        while let Some(ev) = run.pending.pop_front() {
            if let Err(stop) = self.handle(run, ev).await {
                return Flow::Finish(stop);
            }
        }
        let reply = match reply {
            Ok(r) => r,
            Err(e) => {
                run.provider_failures += 1;
                tracing::warn!(error = %e, "model call failed");
                run.conversation.pop();
                if run.provider_failures >= 2 {
                    return Flow::Finish(StopReason::Provider(e.to_string()));
                }
                if let Err(stop) = self.sleep(run, Duration::from_millis(800)).await {
                    return Flow::Finish(stop);
                }
                return Flow::Continue;
            }
        };
        run.provider_failures = 0;
        run.add_usage(reply.usage);
        run.budget.add_cost(
            self.provider
                .pricing()
                .map(|p| p.cost(&reply.usage))
                .unwrap_or(0.0),
        );
        run.report.model_time += reply.latency;
        run.report.model_calls += 1;

        let step = match parse_step(&reply.text) {
            Ok(step) => step,
            Err(err) => {
                run.parse_failures += 1;
                run.conversation
                    .push(ChatMessage::text(Role::Assistant, reply.text.clone()));
                if run.parse_failures >= 3 {
                    return Flow::Finish(StopReason::InvalidOutput(format!(
                        "{err}; the reply was: {}",
                        snippet(&reply.text)
                    )));
                }
                let example = r#"{"thought": "...", "actions": [ ... ]}"#;
                run.note(format!("That reply could not be used: {err}. Answer with one JSON object of the form {example} and nothing else."));
                return Flow::Continue;
            }
        };
        run.parse_failures = 0;
        run.annotations.clear();
        run.budget.add_step();
        run.report.steps += 1;
        let step_no = run.budget.steps();

        let review = self.review(run, &window, &step, step_no).await;
        if review.decision == Decision::Block {
            run.blocks_in_row += 1;
            run.report.guard_blocks += 1;
            if run.blocks_in_row >= 3 {
                return Flow::Finish(StopReason::Blocked(review.summary()));
            }
            run.conversation
                .push(ChatMessage::text(Role::Assistant, reply.text.clone()));
            run.note(format!(
                "The safety review blocked that step: {}. Take a different approach that follows the task, or use 'ask'.",
                review.summary()
            ));
            let view = run.view(
                State::Paused,
                "Step blocked by the safety review",
                Some(review.summary()),
            );
            let _ = self.platform.show(&view).await;
            return Flow::Continue;
        }
        run.blocks_in_row = 0;
        // A reviewer that failed, or worried about the step as a whole, puts
        // every action in front of the operator, whatever the gates say.
        let step_flagged = review.step_flagged();
        run.conversation
            .push(ChatMessage::text(Role::Assistant, reply.text.clone()));

        if run.step_mode && step.actions.iter().any(|a| a.changes_state()) {
            let card = ConfirmCard::step_review(&step);
            match self.confirm(run, &card).await {
                Ok(ConfirmOption::Approve) => {}
                Ok(ConfirmOption::ApproveForTask) => run.step_mode = false,
                Ok(_) => {
                    run.note(format!("The operator declined step {step_no}. Ask what to change, or finish with 'done' if nothing is left."));
                    return Flow::Continue;
                }
                Err(stop) => return Flow::Finish(stop),
            }
        }

        let mut notes: Vec<String> = Vec::new();
        let mut terminal: Option<StopReason> = None;
        for (idx, raw) in step.actions.iter().enumerate() {
            if let Err(stop) = self.drain(run).await {
                return Flow::Finish(stop);
            }
            let action = raw.clamp_to(image.width as i32, image.height as i32);
            match &action {
                Action::Say { text } => {
                    self.speak(run, text).await;
                    continue;
                }
                Action::Annotate { .. } => {
                    self.annotate(run, &geom, &action, image.width, image.height)
                        .await;
                    continue;
                }
                Action::Wait { ms } => {
                    if let Err(stop) = self
                        .sleep(run, Duration::from_millis((*ms).clamp(50, 10_000) as u64))
                        .await
                    {
                        return Flow::Finish(stop);
                    }
                    continue;
                }
                Action::Done { summary } => {
                    terminal = Some(self.finish_line(run, summary));
                    break;
                }
                Action::Ask { text } => {
                    run.bubble = Some(text.clone());
                    self.say(AgentEvent::Ask(text.clone()));
                    terminal = Some(StopReason::Asked(text.clone()));
                    break;
                }
                _ => {}
            }

            let ctx = Context {
                window: &window,
                step_no,
                review: &review,
                flagged: step_flagged,
                seen: Some(&capture),
            };
            let risk = match self.clear_action(run, &ctx, &action, idx, &mut notes).await {
                Err(stop) => return Flow::Finish(stop),
                Ok(Cleared::Skip) => continue,
                Ok(Cleared::End(stop)) => {
                    terminal = Some(stop);
                    break;
                }
                Ok(Cleared::Go(risk)) => risk,
            };

            // The operator reads what the agent is doing, never a step counter.
            let headline = run
                .said
                .clone()
                .unwrap_or_else(|| "Working on it".to_string());
            let view = run.view(State::Acting, headline, Some(action.describe()));
            let _ = self.platform.show(&view).await;

            match self
                .execute(run, &action, &geom, &capture, step_no, risk)
                .await
            {
                Ok(()) => {
                    run.report.actions_executed += 1;
                    run.action_errors = 0;
                }
                Err(Abort::Stale) => {
                    notes.push(format!(
                        "The screen near the target of action {idx} ({}) changed before it ran. Here is a fresh screenshot; look again before acting.",
                        action.describe()
                    ));
                    break;
                }
                Err(Abort::UserTookOver) => {
                    if let Err(stop) = self
                        .pause(
                            run,
                            "Paused: you moved the mouse",
                            "The agent will not touch the pointer again until you resume.",
                        )
                        .await
                    {
                        return Flow::Finish(stop);
                    }
                    run.last_pointer = self
                        .platform
                        .pointer_position()
                        .await
                        .ok()
                        .flatten()
                        .or(run.last_pointer);
                    notes.push("The operator moved the mouse. Here is a fresh screenshot; check the state before continuing.".to_string());
                    break;
                }
                Err(Abort::Focus(reason)) => {
                    if let Err(stop) = self
                        .wait_focus_change(run, "Paused: an off-limits window took focus", &reason)
                        .await
                    {
                        return Flow::Finish(stop);
                    }
                    notes.push(
                        "Focus moved to an off-limits window and back. Here is a fresh screenshot."
                            .to_string(),
                    );
                    break;
                }
                Err(Abort::Failed(e)) => {
                    run.action_errors += 1;
                    notes.push(format!(
                        "Action {idx} ({}) failed: {e}. Try a different approach.",
                        action.describe()
                    ));
                    if run.action_errors >= 3 {
                        terminal = Some(StopReason::Platform(e));
                        break;
                    }
                }
                Err(Abort::Stop(stop)) => return Flow::Finish(stop),
            }
        }

        self.notes(run, &notes);
        match terminal {
            Some(stop) => Flow::Finish(stop),
            None => Flow::Continue,
        }
    }

    /// Gives the model the notes a step collected, as one message.
    fn notes(&mut self, run: &mut Run, notes: &[String]) {
        if notes.is_empty() {
            return;
        }
        let joined = notes
            .iter()
            .map(|n| format!("Note from wingsuit: {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        run.note(joined);
    }

    /// Shows a line of the agent's on the overlay and passes it to chat windows.
    async fn speak(&self, run: &mut Run, text: &str) {
        run.said = Some(text.to_string());
        run.bubble = Some(text.to_string());
        self.say(AgentEvent::Say(text.to_string()));
        let view = run.view(State::Acting, text, None);
        let _ = self.platform.show(&view).await;
    }

    /// Puts an annotation on the overlay, in capture pixels.
    async fn annotate(
        &self,
        run: &mut Run,
        geom: &ViewGeom,
        action: &Action,
        width: u32,
        height: u32,
    ) {
        let Action::Annotate {
            shape,
            x,
            y,
            w,
            h,
            label,
        } = action.clamp_to(width as i32, height as i32)
        else {
            return;
        };
        let tl = geom.to_capture(Point::new(x, y));
        let br = geom.to_capture(Point::new(x + w.max(8), y + h.max(8)));
        run.annotations.push(Annotation {
            shape,
            rect: Rect::new(tl.x, tl.y, br.x - tl.x, br.y - tl.y),
            label,
        });
        if run.annotations.len() > 8 {
            run.annotations.remove(0);
        }
        let headline = run
            .said
            .clone()
            .unwrap_or_else(|| "Working on it".to_string());
        let view = run.view(State::Acting, headline, None);
        let _ = self.platform.show(&view).await;
    }

    /// The overlay's final bubble and the chat windows' last line for 'done'.
    fn finish_line(&self, run: &mut Run, summary: &str) -> StopReason {
        run.bubble = Some(if summary.trim().is_empty() {
            "Done.".to_string()
        } else {
            summary.to_string()
        });
        self.say(AgentEvent::Done(summary.to_string()));
        StopReason::Done(summary.to_string())
    }
    /// Captures a fresh frame and makes it private: other windows blanked,
    /// then cut to the active one. The whole masked output is kept for the
    /// audit screenshots and the freshness check.
    async fn capture(
        &mut self,
        run: &mut Run,
        window: &WindowInfo,
    ) -> Result<(Frame, Frame, ViewGeom), crate::platform::PlatformError> {
        let frame = match self
            .platform
            .frame_after(run.last_seq, Duration::from_millis(1500))
            .await
        {
            Ok(f) => f,
            Err(_) => self.platform.latest_frame().await?,
        };
        run.last_seq = run.last_seq.max(frame.seq);
        let occluders = if self.settings.mask_other_windows
            && let Ok(rects) = self.platform.occluding_windows().await
        {
            rects
        } else {
            Vec::new()
        };
        let crop = privacy::crop_rect(
            &frame,
            window,
            self.settings.scope,
            self.platform.logical_size(),
        );
        let full = privacy::mask(&frame, &occluders);
        let view = privacy::cut(full.clone(), window, crop);
        let (model, geom) = view.model_image(self.settings.max_image_width);
        Ok((full, model, geom))
    }

    /// Injects one action after the freshness checks and pacing.
    async fn execute(
        &mut self,
        run: &mut Run,
        action: &Action,
        geom: &ViewGeom,
        model_capture: &Frame,
        step_no: u32,
        risk: Risk,
    ) -> Result<(), Abort> {
        let caps = self.platform.caps();
        if action.changes_state()
            && let Ok(w) = self.platform.focused_window().await
            && let Some(reason) = self.policy.denied_app(&w)
        {
            return Err(Abort::Focus(reason));
        }

        if action.is_pointer()
            && caps.knows_cursor
            && let Ok(Some(p)) = self.platform.pointer_position().await
        {
            if let Some(last) = run.last_pointer
                && p.distance_to(last) > 8.0
            {
                self.record("interrupt", &serde_json::json!({ "step": step_no, "pointer": [p.x, p.y], "expected": [last.x, last.y] }));
                return Err(Abort::UserTookOver);
            }
            run.last_pointer = Some(p);
        }

        if action.is_pointer()
            && run.stale_streak < 2
            && let Some(target) = action.target()
        {
            let ct = geom.to_capture(target);
            let region = Rect::around(ct, ((56.0 * geom.scale).max(24.0)) as i32);
            if let Ok(live) = self
                .platform
                .frame_after(model_capture.seq, Duration::ZERO)
                .await
            {
                let ratio = live.diff_ratio(model_capture, region, 28);
                if ratio > 0.35 {
                    run.stale_streak += 1;
                    self.record(
                        "stale_target",
                        &serde_json::json!({ "step": step_no, "action": action, "changed": ratio }),
                    );
                    return Err(Abort::Stale);
                }
            }
        }

        let wait = run.budget.action_wait();
        if !wait.is_zero() {
            self.sleep(run, wait).await.map_err(Abort::Stop)?;
        }
        let pacing = self.policy.speed.pacing();
        if let Some(last) = run.last_action_at {
            let since = last.elapsed();
            if since < pacing.min_interval {
                self.sleep(run, pacing.min_interval - since)
                    .await
                    .map_err(Abort::Stop)?;
            }
        }

        let started = Instant::now();
        let result = self.platform.perform(action, geom).await;
        run.last_action_at = Some(Instant::now());
        match result {
            Ok(()) => {
                run.budget.record_action();
                if let Some(t) = action.target() {
                    run.last_pointer = Some(geom.to_capture(t));
                }
                run.stale_streak = 0;
                self.record(
                    "action",
                    &serde_json::json!({ "step": step_no, "action": action, "risk": risk.label(), "latency_ms": started.elapsed().as_millis() as u64, "target": run.target }),
                );
                if action.changes_state() {
                    self.settle(run).await;
                }
                Ok(())
            }
            Err(e) => Err(Abort::Failed(e.to_string())),
        }
    }

    /// Waits for the screen to stop changing after an action, within the pacing limits.
    async fn settle(&mut self, run: &mut Run) {
        let pacing = self.policy.speed.pacing();
        let started = Instant::now();
        let full = Rect::new(0, 0, i32::MAX / 4, i32::MAX / 4);
        let mut previous: Option<Frame> = None;
        let mut stable = 0u32;
        while started.elapsed() < pacing.settle_timeout {
            let frame = match self
                .platform
                .frame_after(run.last_seq, Duration::from_millis(150))
                .await
            {
                Ok(f) => f,
                Err(_) => {
                    if started.elapsed() >= pacing.settle_min {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
            };
            run.last_seq = run.last_seq.max(frame.seq);
            match &previous {
                Some(p) if frame.diff_ratio(p, full, 14) < 0.01 => {
                    stable += 1;
                    if stable >= 2 && started.elapsed() >= pacing.settle_min {
                        break;
                    }
                }
                Some(_) => stable = 0,
                None => {}
            }
            previous = Some(frame);
        }
    }

    async fn finish(&mut self, run: &mut Run, stop: StopReason) -> TaskReport {
        if !stop.is_success() {
            self.say(AgentEvent::Failed(stop.describe()));
        }
        run.report.duration = run.started.elapsed();
        run.report.cost = run.has_pricing.then(|| run.budget.cost());
        run.report.history = run.conversation.clone();
        run.report.stop = Some(stop.clone());
        self.record(
            "task_end",
            &serde_json::json!({
                "stop": stop.describe(),
                "steps": run.report.steps,
                "actions_executed": run.report.actions_executed,
                "actions_skipped": run.report.actions_skipped,
                "confirmations_asked": run.report.confirmations_asked,
                "confirmations_denied": run.report.confirmations_denied,
                "guard_blocks": run.report.guard_blocks,
                "input_tokens": run.report.input_tokens,
                "output_tokens": run.report.output_tokens,
                "duration_ms": run.report.duration.as_millis() as u64,
            }),
        );
        let (state, headline, detail) = match &stop {
            StopReason::Done(s) => {
                run.bubble = Some(if s.trim().is_empty() {
                    "Done.".to_string()
                } else {
                    s.clone()
                });
                (State::Done, s.clone(), None)
            }
            StopReason::Asked(q) => {
                run.bubble = Some(q.clone());
                (
                    State::Done,
                    "The agent has a question".to_string(),
                    Some(q.clone()),
                )
            }
            StopReason::Stopped => {
                run.bubble = Some("Stopped at your request.".to_string());
                (State::Done, "Stopped at your request".to_string(), None)
            }
            other => {
                run.bubble = Some(other.describe());
                (State::Error, "Stopped".to_string(), Some(other.describe()))
            }
        };
        let mut view = run.view(state, headline, detail);
        view.annotations.clear();
        let _ = self.platform.show(&view).await;
        std::mem::take(&mut run.report)
    }
}

fn snippet(text: &str) -> String {
    let mut s: String = text.trim().chars().take(240).collect();
    if text.trim().chars().count() > 240 {
        s.push_str("...");
    }
    s
}

/// What the gates need to know about the step an action belongs to.
#[derive(Debug, Clone, Copy)]
struct Context<'a> {
    window: &'a WindowInfo,
    step_no: u32,
    review: &'a GuardReport,
    /// The reviewer is worried about the step as a whole.
    flagged: bool,
    /// What the agent looked at, saved when the audit keeps confirmation screenshots.
    seen: Option<&'a Frame>,
}

/// What the policy decided for one action.
enum Cleared {
    /// Run it, at this risk.
    Go(Risk),
    /// Leave it out; the model is told why.
    Skip,
    /// Leave it out and end the task here.
    End(StopReason),
}

/// The agent tests, run once on each loop. The file reads `LOOP` to know which.
#[cfg(test)]
mod tests {
    const LOOP: LoopMode = LoopMode::Stream;
    include!("agent/tests.rs");
}

#[cfg(test)]
mod turn_tests {
    const LOOP: LoopMode = LoopMode::Turn;
    include!("agent/tests.rs");
}

#[cfg(test)]
mod stream_tests;
