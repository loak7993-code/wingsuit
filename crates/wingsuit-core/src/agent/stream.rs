//! The stream loop: the planner answers with a short plan from the newest
//! private frame, the plan is reviewed once, and an interruptible executor
//! runs it action by action. Anything that takes the plan off its rails
//! flushes the rest of the queue with a reason in the audit trail, and the
//! planner is asked again from the newest frame.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;
use crate::action::Step;
use crate::ground::{SEARCH_RADIUS, Template};
use crate::platform::{CancelFlag, Outcome, PlatformError};
use crate::provider::{ChatResponse, ProviderError};
use crate::ring::{Entry, FrameRing, FrameStream, Settled};
use crate::ui::State;

/// The most actions one reply may carry as a plan.
pub const MAX_PLAN_ACTIONS: usize = 8;
/// How much of the window an action may change before the plan's next key
/// press counts as made for a screen that is gone. A key press after a big
/// change is the pattern that matters: a confirmation dialog the planner never
/// saw, then Enter.
const UNEXPECTED_KEY: f32 = 0.2;
/// The same for typed text. A field taking focus repaints a large part of a
/// window on its own, and typing into it is what the plan was for; only a
/// change on the scale of a new page stops it.
const UNEXPECTED_TYPE: f32 = 0.5;
/// The share of sampled pixels around a target that must differ before the
/// target counts as moved. The turn loop uses the same figure.
const STALE_RATIO: f32 = 0.35;
/// Pixel differences below this do not count when deciding that a new
/// screenshot would be the same as the last one.
const SAME_SCREEN_TOLERANCE: u8 = 8;

/// Why the executor left a plan before its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// An instruction from the operator or a voice was admitted.
    Steer,
    Stop,
    /// The operator paused the agent.
    Paused,
    /// The operator took the pointer.
    Pointer,
    /// Another window is in front, or the window moved or changed size.
    Focus,
    /// The pixels around a target changed and the target could not be found again.
    LostAnchor,
    /// An action changed most of the window.
    ScreenChanged,
    /// A ceiling was reached; the budget card follows.
    Budget,
}

impl Reason {
    fn label(self) -> &'static str {
        match self {
            Reason::Steer => "steer",
            Reason::Stop => "stop",
            Reason::Paused => "paused",
            Reason::Pointer => "pointer",
            Reason::Focus => "focus",
            Reason::LostAnchor => "lost_anchor",
            Reason::ScreenChanged => "screen_changed",
            Reason::Budget => "budget",
        }
    }
}

/// How the executor left a plan.
enum Left {
    Done,
    Flush,
    End(StopReason),
}

/// One reviewed plan and what the executor needs to run it.
struct Plan {
    step: Step,
    no: u32,
    review: GuardReport,
    flagged: bool,
    window: WindowInfo,
    /// The frame the plan was made from, with the pixels each anchor is cut from.
    frame: Arc<Entry>,
    /// Size of the image the model saw.
    size: (i32, i32),
    geom: ViewGeom,
    steers: u32,
    pauses: u32,
}

impl Plan {
    /// Why the plan can no longer run as reviewed, when it cannot.
    fn interrupted(&self, run: &Run) -> Option<Reason> {
        if run.steers != self.steers {
            Some(Reason::Steer)
        } else if run.pauses != self.pauses {
            Some(Reason::Paused)
        } else {
            None
        }
    }
}

/// What the grounding made of a planned target.
enum Grounded {
    /// Still where the planner saw it.
    Planned,
    /// Found a little away; run it there.
    Moved(Point),
    /// The pixels changed and nothing looks like the target any more.
    Lost,
}

enum Got {
    Event(Option<UserEvent>),
    Reply(Result<ChatResponse, ProviderError>),
}

enum Planned {
    Steered,
    Reply(Result<ChatResponse, ProviderError>),
}

enum Drag<T> {
    Done(T),
    Event(Option<UserEvent>),
}

enum InjectError {
    /// The task must end now.
    Event {
        stop: StopReason,
        /// The input was stopped part way and undone as far as the platform could.
        partly: bool,
    },
    Platform(String),
}

impl From<PlatformError> for InjectError {
    fn from(e: PlatformError) -> Self {
        InjectError::Platform(e.to_string())
    }
}

impl From<StopReason> for InjectError {
    fn from(stop: StopReason) -> Self {
        InjectError::Event {
            stop,
            partly: false,
        }
    }
}

impl Agent {
    /// The stream loop. A pump keeps the ring holding the newest private
    /// frame for as long as the task runs.
    pub(super) async fn stream_loop(&mut self, run: &mut Run) -> StopReason {
        let stream = FrameStream::start(
            Arc::clone(&self.platform),
            privacy::Privacy {
                scope: self.settings.scope,
                mask_other_windows: self.settings.mask_other_windows,
            },
            self.settings.frames_per_second,
        );
        loop {
            match self.stream_step(run, &stream).await {
                Flow::Continue => {}
                Flow::Finish(stop) => return stop,
            }
        }
    }

    /// One plan: see, think, review, ask, act.
    async fn stream_step(&mut self, run: &mut Run, stream: &FrameStream) -> Flow {
        let window = match self.start_step(run).await {
            Start::Go(window) => window,
            Start::Again => return Flow::Continue,
            Start::Finish(stop) => return Flow::Finish(stop),
        };
        self.progress(Phase::Planning, 0, 0);
        let entry = match self.newest(run, stream, &window).await {
            Ok(entry) => entry,
            Err(e) => {
                run.action_errors += 1;
                tracing::warn!(error = %e, "no frame to look at");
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
        let (image, geom) = entry.frame().model_image(self.settings.max_image_width);
        if let Err(e) = self.show_frame(run, &entry, &image, step_no) {
            return Flow::Finish(StopReason::Platform(e));
        }

        let view = run.view(State::Thinking, "Thinking", None);
        let _ = self.platform.show(&view).await;
        let request = self.request(
            run,
            prompt::system(
                LoopMode::Stream,
                self.settings.scope,
                image.width,
                image.height,
            ),
        );
        let provider = Arc::clone(&self.provider);
        let pending = provider.chat(&request);
        tokio::pin!(pending);
        let outcome = loop {
            let got = tokio::select! {
                biased;
                ev = async { if run.events_closed { std::future::pending::<()>().await; } self.events.recv().await } => Got::Event(ev),
                r = &mut pending => Got::Reply(r),
            };
            match got {
                Got::Reply(r) => break Planned::Reply(r),
                Got::Event(None) => continue,
                Got::Event(Some(ev)) => {
                    let before = run.steers;
                    if let Err(stop) = self.handle(run, ev).await {
                        return Flow::Finish(stop);
                    }
                    // An instruction admitted while the planner thinks makes
                    // the reply it is working on a plan for a request that is
                    // no longer the whole request. That call is dropped,
                    // never run.
                    if run.steers != before {
                        break Planned::Steered;
                    }
                }
            }
        };
        let reply = match outcome {
            Planned::Steered => {
                self.record(
                    "flush",
                    &json!({ "step": step_no, "reason": "steer", "phase": "planning", "dropped": 0 }),
                );
                run.report.flushes += 1;
                return Flow::Continue;
            }
            Planned::Reply(Err(e)) => {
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
            Planned::Reply(Ok(reply)) => reply,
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

        let mut step = match parse_step(&reply.text) {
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
                "The safety review blocked that plan: {}. Take a different approach that follows the task, or use 'ask'.",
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
        // A reviewer that failed, or worried about the plan as a whole, puts
        // every action in front of the operator, whatever the gates say.
        let flagged = review.step_flagged();
        run.conversation
            .push(ChatMessage::text(Role::Assistant, reply.text.clone()));

        let mut notes: Vec<String> = Vec::new();
        if step.actions.len() > MAX_PLAN_ACTIONS {
            notes.push(format!(
                "Only the first {MAX_PLAN_ACTIONS} actions of that reply run as one plan; {} were dropped. List fewer actions per reply, and end the list where a new screenshot is needed.",
                step.actions.len() - MAX_PLAN_ACTIONS
            ));
            step.actions.truncate(MAX_PLAN_ACTIONS);
        }
        self.record(
            "plan",
            &json!({ "step": step_no, "thought": step.thought, "actions": step.actions, "decision": format!("{:?}", review.decision) }),
        );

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

        let mut plan = Plan {
            step,
            no: step_no,
            review,
            flagged,
            window,
            frame: entry,
            size: (image.width as i32, image.height as i32),
            geom,
            steers: run.steers,
            pauses: run.pauses,
        };
        let left = self.execute_plan(run, stream, &mut plan, &mut notes).await;
        self.notes(run, &notes);
        match left {
            Left::Done | Left::Flush => {
                run.action_errors = 0;
                Flow::Continue
            }
            Left::End(stop) => Flow::Finish(stop),
        }
    }

    /// The newest private frame, which the pump has kept ready: no capture to
    /// wait for unless nothing was ever pushed. When focus moved to another
    /// window on a screen that is not changing, the ring has not followed
    /// yet, so the pump is asked to look again.
    async fn newest(
        &mut self,
        run: &mut Run,
        stream: &FrameStream,
        window: &WindowInfo,
    ) -> Result<Arc<Entry>, PlatformError> {
        let ring = stream.ring();
        let entry = match ring.latest() {
            Some(entry) => entry,
            None => match ring.wait_after(0, Duration::from_millis(1500)).await {
                Ok(entry) => entry,
                Err(_) => ring.latest().ok_or(PlatformError::FrameTimeout)?,
            },
        };
        let entry = if entry.frame().shows_same_view(window) {
            entry
        } else {
            stream.refresh();
            match ring
                .wait_after(entry.seq(), Duration::from_millis(500))
                .await
            {
                Ok(fresh) => fresh,
                Err(_) => entry,
            }
        };
        run.frame_seq = run.frame_seq.max(entry.seq());
        Ok(entry)
    }

    /// Gives the planner its screenshot, or tells it the screen has not
    /// changed since the last one when every sampled pixel matches.
    fn show_frame(
        &mut self,
        run: &mut Run,
        entry: &Arc<Entry>,
        image: &Frame,
        step_no: u32,
    ) -> Result<(), String> {
        let whole = Rect::new(0, 0, i32::MAX / 4, i32::MAX / 4);
        let same = run.sent.as_ref().is_some_and(|sent| {
            sent.frame()
                .frame()
                .diff_ratio(entry.frame().frame(), whole, SAME_SCREEN_TOLERANCE)
                == 0.0
        });
        if same && newest_screenshot_is_live(&run.conversation) {
            run.report.frames_reused += 1;
            run.note(prompt::unchanged_message(step_no));
            return Ok(());
        }
        let part = frame_to_part(
            image,
            self.settings.image_format,
            self.settings.image_quality,
        )?;
        run.report.frames_sent += 1;
        if self.audit.screenshots() == ScreenshotPolicy::Always {
            let _ = self.audit.save_frame(image, step_no, "model");
        }
        let mut message = ChatMessage::text(
            Role::User,
            prompt::step_message(step_no, image.width, image.height, &[]),
        );
        message.content.push(part);
        run.conversation.push(message);
        run.trim_history(self.settings.history_images);
        run.sent = Some(Arc::clone(entry));
        Ok(())
    }

    /// Runs a reviewed plan one action at a time.
    async fn execute_plan(
        &mut self,
        run: &mut Run,
        stream: &FrameStream,
        plan: &mut Plan,
        notes: &mut Vec<String>,
    ) -> Left {
        let ring = stream.ring();
        let total = plan.step.actions.len();
        for idx in 0..total {
            let raw = plan.step.actions[idx].clone();
            self.progress(Phase::Acting, total - idx, total);
            if let Err(stop) = self.drain(run).await {
                self.note_flush(run, plan, idx, total - idx, Reason::Stop, json!({}));
                return Left::End(stop);
            }
            if let Some(reason) = plan.interrupted(run) {
                return self.flush(run, plan, idx, total - idx, reason);
            }
            if let Some(stop) = self.audit_stopped() {
                return Left::End(stop);
            }
            let action = raw.clamp_to(plan.size.0, plan.size.1);
            match &action {
                Action::Say { text } => {
                    self.speak(run, text).await;
                    continue;
                }
                Action::Annotate { .. } => {
                    self.annotate(
                        run,
                        &plan.geom,
                        &action,
                        plan.size.0 as u32,
                        plan.size.1 as u32,
                    )
                    .await;
                    continue;
                }
                Action::Wait { ms } => {
                    let wait = Duration::from_millis((*ms).clamp(50, 10_000) as u64);
                    if let Err(stop) = self.sleep(run, wait).await {
                        self.note_flush(run, plan, idx, total - idx, Reason::Stop, json!({}));
                        return Left::End(stop);
                    }
                    if let Some(reason) = plan.interrupted(run) {
                        return self.flush(run, plan, idx + 1, total - idx - 1, reason);
                    }
                    continue;
                }
                Action::Done { summary } => return Left::End(self.finish_line(run, summary)),
                Action::Ask { text } => {
                    run.bubble = Some(text.clone());
                    self.say(AgentEvent::Ask(text.clone()));
                    return Left::End(StopReason::Asked(text.clone()));
                }
                _ => {}
            }
            let action = if action.changes_state() {
                match self
                    .check_desktop(run, ring, plan, idx, &action, notes)
                    .await
                {
                    Ok(action) => action,
                    Err(left) => return left,
                }
            } else {
                action
            };
            // The budget is read before the gate, so a card is never raised for
            // an action a ceiling forbids anyway.
            if let Some(exhausted) = run.budget.exhausted() {
                notes.push(format!(
                    "The budget stopped the plan before action {idx}: {exhausted}. It and the rest were not run."
                ));
                return self.flush(run, plan, idx, total - idx, Reason::Budget);
            }
            let ctx = Context {
                window: &plan.window,
                step_no: plan.no,
                review: &plan.review,
                flagged: plan.flagged,
                seen: Some(plan.frame.frame().frame()),
            };
            let risk = match self.clear_action(run, &ctx, &action, idx, notes).await {
                Err(stop) => return Left::End(stop),
                Ok(Cleared::Skip) => continue,
                Ok(Cleared::End(stop)) => return Left::End(stop),
                Ok(Cleared::Go(risk)) => risk,
            };
            // A card can take minutes; read what arrived while it was up.
            if let Err(stop) = self.drain(run).await {
                self.note_flush(run, plan, idx, total - idx, Reason::Stop, json!({}));
                return Left::End(stop);
            }
            if let Some(reason) = plan.interrupted(run) {
                return self.flush(run, plan, idx, total - idx, reason);
            }
            if let Err(stop) = self.pace(run).await {
                self.note_flush(run, plan, idx, total - idx, Reason::Stop, json!({}));
                return Left::End(stop);
            }
            if let Some(reason) = plan.interrupted(run) {
                return self.flush(run, plan, idx, total - idx, reason);
            }

            // The operator reads what the agent is doing, never a step counter.
            let headline = run
                .said
                .clone()
                .unwrap_or_else(|| "Working on it".to_string());
            let view = run.view(State::Acting, headline, Some(action.describe()));
            let _ = self.platform.show(&view).await;

            let before = ring.latest().unwrap_or_else(|| Arc::clone(&plan.frame));
            let started = Instant::now();
            let injected = self.inject(run, &action, &plan.geom).await;
            run.last_action_at = Some(Instant::now());
            match injected {
                Ok(Outcome::Cancelled) => {
                    let reason = plan.interrupted(run).unwrap_or(Reason::Paused);
                    notes.push(format!(
                        "Action {idx} ({}) was interrupted part way, so it was undone as far as the app allows and the rest were not run. Here is a fresh screenshot.",
                        action.describe()
                    ));
                    self.note_flush(
                        run,
                        plan,
                        idx,
                        total - idx - 1,
                        reason,
                        json!({ "partly": true }),
                    );
                    return Left::Flush;
                }
                Ok(_) => {
                    run.budget.record_action();
                    run.report.actions_executed += 1;
                    run.action_errors = 0;
                    if let Some(t) = action.target() {
                        run.last_pointer = Some(plan.geom.to_capture(t));
                    }
                    self.record(
                        "action",
                        &json!({ "step": plan.no, "action": action, "risk": risk.label(), "latency_ms": started.elapsed().as_millis() as u64, "target": run.target }),
                    );
                }
                Err(InjectError::Event { stop, partly }) => {
                    let dropped = if partly { total - idx - 1 } else { total - idx };
                    self.note_flush(
                        run,
                        plan,
                        idx,
                        dropped,
                        Reason::Stop,
                        json!({ "partly": partly }),
                    );
                    return Left::End(stop);
                }
                Err(InjectError::Platform(e)) => {
                    run.action_errors += 1;
                    notes.push(format!(
                        "Action {idx} ({}) failed: {e}. Try a different approach.",
                        action.describe()
                    ));
                    if run.action_errors >= 3 {
                        return Left::End(StopReason::Platform(e));
                    }
                    continue;
                }
            }

            if !action.changes_state() {
                continue;
            }
            let settled = match self.wait_still(run, ring, before).await {
                Ok(settled) => settled,
                Err(stop) => {
                    self.note_flush(run, plan, idx, total - idx - 1, Reason::Stop, json!({}));
                    return Left::End(stop);
                }
            };
            let limit = plan
                .step
                .actions
                .iter()
                .skip(idx + 1)
                .find(|a| a.changes_state())
                .and_then(change_limit);
            if let Some(limit) = limit
                && settled.changed >= limit
            {
                notes.push(format!(
                    "Action {idx} ({}) changed most of the screen, so the rest of the plan was not run. Here is a fresh screenshot.",
                    action.describe()
                ));
                self.note_flush(
                    run,
                    plan,
                    idx + 1,
                    total - idx - 1,
                    Reason::ScreenChanged,
                    json!({ "changed": settled.changed }),
                );
                return Left::Flush;
            }
        }
        Left::Done
    }

    /// Focus, pointer and grounding: everything that decides whether the
    /// screen is still the one the plan was made for. `Err` leaves the plan.
    #[allow(clippy::too_many_arguments)]
    async fn check_desktop(
        &mut self,
        run: &mut Run,
        ring: &FrameRing,
        plan: &Plan,
        idx: usize,
        action: &Action,
        notes: &mut Vec<String>,
    ) -> Result<Action, Left> {
        let total = plan.step.actions.len();
        if let Ok(window) = self.platform.focused_window().await {
            if let Some(reason) = self.policy.denied_app(&window) {
                if let Err(stop) = self
                    .wait_focus_change(run, "Paused: an off-limits window took focus", &reason)
                    .await
                {
                    return Err(Left::End(stop));
                }
                notes.push(
                    "Focus moved to an off-limits window and back. Here is a fresh screenshot."
                        .to_string(),
                );
                return Err(self.flush(run, plan, idx, total - idx, Reason::Focus));
            }
            if !plan.frame.frame().shows_same_view(&window) {
                run.target = Some(window.label());
                notes.push(format!(
                    "Focus moved to {} while the plan ran, so action {idx} ({}) and the rest were not run. Here is a fresh screenshot.",
                    window.label(),
                    action.describe()
                ));
                return Err(self.flush(run, plan, idx, total - idx, Reason::Focus));
            }
        }
        if action.is_pointer()
            && self.platform.caps().knows_cursor
            && let Ok(Some(p)) = self.platform.pointer_position().await
        {
            if let Some(last) = run.last_pointer
                && p.distance_to(last) > 8.0
            {
                self.record("interrupt", &json!({ "step": plan.no, "pointer": [p.x, p.y], "expected": [last.x, last.y] }));
                if let Err(stop) = self
                    .pause(
                        run,
                        "Paused: you moved the mouse",
                        "The agent will not touch the pointer again until you resume.",
                    )
                    .await
                {
                    return Err(Left::End(stop));
                }
                run.last_pointer = self
                    .platform
                    .pointer_position()
                    .await
                    .ok()
                    .flatten()
                    .or(run.last_pointer);
                notes.push(
                    "The operator moved the mouse. Here is a fresh screenshot; check the state before continuing."
                        .to_string(),
                );
                return Err(self.flush(run, plan, idx, total - idx, Reason::Pointer));
            }
            run.last_pointer = Some(p);
        }
        match ground(plan, ring.latest().as_deref(), action) {
            Grounded::Planned => Ok(action.clone()),
            Grounded::Moved(to) => {
                let moved = action.retargeted(to);
                self.record(
                    "relocate",
                    &json!({ "step": plan.no, "action": idx, "from": action.anchor(), "to": to }),
                );
                run.report.relocations += 1;
                Ok(moved)
            }
            Grounded::Lost => {
                self.record(
                    "stale_target",
                    &json!({ "step": plan.no, "action": action, "changed": true }),
                );
                notes.push(format!(
                    "The screen near the target of action {idx} ({}) changed before it ran and the target could not be found again. Here is a fresh screenshot; look again before acting.",
                    action.describe()
                ));
                Err(self.flush(run, plan, idx, total - idx, Reason::LostAnchor))
            }
        }
    }

    /// Waits for the per-minute ceiling and the speed's minimum interval,
    /// reading events meanwhile.
    async fn pace(&mut self, run: &mut Run) -> Result<(), StopReason> {
        let wait = run.budget.action_wait();
        if !wait.is_zero() {
            self.sleep(run, wait).await?;
        }
        let pacing = self.policy.speed.pacing();
        if let Some(last) = run.last_action_at
            && let Some(rest) = pacing.min_interval.checked_sub(last.elapsed())
            && !rest.is_zero()
        {
            self.sleep(run, rest).await?;
        }
        Ok(())
    }

    /// Injects one input. A drag runs in parts and reads the cancel flag
    /// between them; events are read while it runs.
    async fn inject(
        &mut self,
        run: &mut Run,
        action: &Action,
        geom: &ViewGeom,
    ) -> Result<Outcome, InjectError> {
        // The future holds the platform, not the agent, so events can be read meanwhile.
        let platform = Arc::clone(&self.platform);
        if !matches!(action, Action::Drag { .. }) {
            return platform
                .perform(action, geom)
                .await
                .map(|_| Outcome::Injected)
                .map_err(InjectError::from);
        }
        let flag = CancelFlag::default();
        let pending = platform.perform_cancellable(action, geom, &flag);
        tokio::pin!(pending);
        let mut ending: Option<StopReason> = None;
        let result = loop {
            let got = tokio::select! {
                biased;
                r = &mut pending => Drag::Done(r),
                ev = async { if run.events_closed { std::future::pending::<()>().await; } self.events.recv().await } => Drag::Event(ev),
            };
            let Drag::Event(ev) = got else {
                let Drag::Done(result) = got else {
                    unreachable!("a select arm is one of the two")
                };
                break result;
            };
            let Some(ev) = ev else {
                continue;
            };
            match ev {
                UserEvent::Stop => {
                    // The drag is let out cleanly first; the task ends after it.
                    flag.set();
                    ending = Some(StopReason::Stopped);
                }
                UserEvent::Pause => {
                    flag.set();
                    self.handle(run, ev).await?;
                }
                UserEvent::Steer { .. } => {
                    let before = run.steers;
                    self.handle(run, ev).await?;
                    if run.steers != before {
                        flag.set();
                    }
                }
                other => self.handle(run, other).await?,
            }
        };
        if let Some(stop) = ending {
            let partly = matches!(result, Ok(Outcome::Cancelled));
            return Err(InjectError::Event { stop, partly });
        }
        result.map_err(InjectError::from)
    }

    /// Lets the screen settle after an action, reading events meanwhile.
    async fn wait_still(
        &mut self,
        run: &mut Run,
        ring: &FrameRing,
        before: Arc<Entry>,
    ) -> Result<Settled, StopReason> {
        let pacing = self.policy.speed.pacing();
        let pending = ring.settle(before, &pacing);
        tokio::pin!(pending);
        loop {
            let got = tokio::select! {
                biased;
                settled = &mut pending => return Ok(settled),
                ev = async { if run.events_closed { std::future::pending::<()>().await; } self.events.recv().await } => ev,
            };
            if let Some(ev) = got {
                self.handle(run, ev).await?;
            }
        }
    }

    /// Records that the executor left a plan: why, at which action, and how
    /// many actions of it never ran.
    fn note_flush(
        &mut self,
        run: &mut Run,
        plan: &Plan,
        at: usize,
        dropped: usize,
        reason: Reason,
        detail: serde_json::Value,
    ) {
        let mut data = json!({
            "step": plan.no,
            "reason": reason.label(),
            "action": at,
            "dropped": dropped,
            "actions": plan.step.actions.len(),
        });
        if let (Some(out), Some(extra)) = (data.as_object_mut(), detail.as_object()) {
            out.extend(extra.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        self.record("flush", &data);
        run.report.flushes += 1;
    }

    /// The same, for a plan that goes back to the planner.
    fn flush(
        &mut self,
        run: &mut Run,
        plan: &Plan,
        at: usize,
        dropped: usize,
        reason: Reason,
    ) -> Left {
        self.note_flush(run, plan, at, dropped, reason, json!({}));
        Left::Flush
    }
}

/// Whether the last screenshot is still in the conversation, so the planner
/// can be pointed at it instead of being sent the same pixels again.
fn newest_screenshot_is_live(conversation: &[ChatMessage]) -> bool {
    for message in conversation.iter().rev() {
        let dropped = message
            .content
            .iter()
            .any(|p| matches!(p, ContentPart::Text(t) if t == "[earlier screenshot omitted]"));
        if dropped {
            return false;
        }
        if message.has_image() {
            return true;
        }
    }
    false
}

/// How much of the window the action before `next` may change before `next`
/// is dropped. A pointer action is checked against the live frame by its own
/// target, so it needs no limit here; typed text tolerates a focus highlight;
/// a key press after a large change is stopped.
fn change_limit(next: &Action) -> Option<f32> {
    if !next.changes_state() || next.anchor().is_some() {
        return None;
    }
    Some(match next {
        Action::Type { .. } => UNEXPECTED_TYPE,
        _ => UNEXPECTED_KEY,
    })
}

/// Compares the pixels around a planned target with the newest frame and,
/// when they changed, looks for the same pixels nearby.
fn ground(plan: &Plan, live: Option<&Entry>, action: &Action) -> Grounded {
    let Some(target) = action.anchor() else {
        return Grounded::Planned;
    };
    let Some(live) = live else {
        return Grounded::Planned;
    };
    if live.seq() == plan.frame.seq() {
        return Grounded::Planned;
    }
    let capture = plan.geom.to_capture(target);
    let at = plan.frame.frame().to_frame(capture);
    let region = Rect::around(at, (56.0 * plan.geom.scale).max(24.0) as i32);
    let planned = plan.frame.frame().frame();
    if live.frame().frame().diff_ratio(planned, region, 28) <= STALE_RATIO {
        return Grounded::Planned;
    }
    let Some(template) = Template::cut(planned, at) else {
        return Grounded::Lost;
    };
    match template.locate(live.frame().frame(), at, SEARCH_RADIUS) {
        Some(found) if found.at == at => Grounded::Planned,
        Some(found) => {
            let scale = plan.geom.scale;
            Grounded::Moved(Point::new(
                (found.at.x as f32 / scale).round() as i32,
                (found.at.y as f32 / scale).round() as i32,
            ))
        }
        None => Grounded::Lost,
    }
}
