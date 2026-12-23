# The real-time loop

wingsuit has two agent loops behind one set of gates. `[agent] loop` picks one;
`stream` is the default and `turn` is the loop wingsuit had before, kept as the
fallback and as the baseline for the benchmark.

## What the code did before this change

- PipeWire already streamed continuously. The capture thread in
  `wingsuit-platform/src/pipewire.rs` copies every buffer the compositor sends
  into a `FrameSlot`, between steps as well as during them. Nothing stopped or
  restarted the stream.
- Cropping and masking happened per step, in `Agent::capture` in
  `wingsuit-core/src/agent.rs`: the loop waited up to 1.5 s for a frame newer
  than the last one it had seen, blanked the other windows, cropped to the
  focused window, resized, and encoded. So the raw, unmasked frame was the
  thing the agent handled, and privacy was a step in the loop rather than a
  property of the frame.
- One model call bought one step. A step could carry several actions, and the
  reviewer already looked at the whole step once, but every action then waited
  for a fresh frame, and the next step waited for the cloud again.
- A steer (`wingsuit say`, a message from the chat window, a push-to-talk
  transcript) was admitted between steps only. One that arrived while the model
  was thinking was queued and read after the reply.

## The stream loop

### Seeing: the privacy filter and the ring

`privacy::prepare` is the only way a captured frame becomes a `PrivateFrame`:
it crops to the focused window (or keeps the whole output under
`privacy.scope = "output"`), blanks every window above or beside it, and
records what it blanked. `PrivateFrame` has no public constructor, so the
planner and the grounder can only ever hold a frame that went through it.

A pump task feeds a `FrameRing` from the platform: it waits for each new raw
frame, transforms it, and pushes it, at most `max_fps` times a second. The
ring keeps the last few private frames, each with a tile map (mean brightness
of 16 px cells) for the change detector, and wakes waiters:

- `wait_after(seq, timeout)`: the next frame, already masked and cropped. The
  planner does not even need it: it takes `latest()`, which the pump keeps
  current, and waits only when nothing was ever pushed.
- `settle(after, pacing)`: waits until the screen stops changing after an
  action, within the speed's settle limits. Two like frames in a row, or a
  quiet gap of the speed's minimum settle time (40 ms at fast), mean still.
- `change(a, b, region)`: the fraction of tiles that differ, whole frame or
  inside one region.

When every sampled pixel of the newest frame matches the one the model last
saw (and that screenshot is still in the conversation), the planner is told so
in words and the earlier screenshot is reused instead of being encoded and
sent again. A blinking caret is a change; a click's 5 px mark is too.

The turn loop keeps its own capture path, built on the same two functions
(`mask`, then `cut`), so both loops mask by the same code.

### The platform

`wingsuit-platform` needed little for this. The PipeWire stream was already
continuous and already fed a shared latest-frame buffer; the pump reads that
buffer through the same `frame_after` the turn loop used. Two things changed:

- The KWin bridge script runs a 50 ms timer and pushes the cursor position
  over the session bus. `pointer_position()` serves that from memory (1.6
  microseconds in the nested harness; the one-shot script it replaces took
  120 ms or more), so the executor can check who has the pointer before every
  action without paying a script round trip each time. A KWin without
  `QTimer` in its script engine logs it and keeps the one-shot path.
- A drag is injected in parts (`perform_cancellable`): move, press, eight
  steps, release, with the cancel flag read before each step. A cancelled
  drag goes back to where it began and releases there.

### Planning: the plan is the step

The planner answers with the same JSON as before: a thought and a list of
actions. In stream mode the list is a plan of at most `MAX_PLAN_ACTIONS` (8)
actions. The system prompt tells the model that the actions run one after
another without a new screenshot in between, so it lists only actions whose
targets are on the screenshot it has, and ends the list before anything that
depends on a screen it has not seen.

The plan is reviewed once, exactly as a step was: the built-in rules always,
the second model when `[guard]` says so, against the request plus every later
instruction. A reviewer that fails puts every action of the plan in front of
the operator. A block sends the planner away to try something else. Step mode
shows the whole plan on one card.

### Acting: the interruptible executor

The executor runs the reviewed queue one action at a time. Before each action,
in this order:

1. **Events.** Stop ends the task. An admitted steer, a pause, anything that
   takes the plan off its rails, flushes the queue (below). A steer that
   policy refuses (screen content, an unverified voice when audio cannot
   authorize) is noted and changes nothing.
2. **Audit.** A trail that cannot be written stops the task before the action.
3. **Focus.** An off-limits app pauses until focus moves on. A different
   window, or one that moved or changed size, flushes the queue.
4. **Pointer.** If the compositor reports the pointer somewhere other than
   where the executor left it, the task pauses until the operator resumes, and
   the queue is flushed when they do.
5. **Grounding.** For a click, double-click, scroll or zoom: the pixels around
   the target are compared with the planner's frame. Unchanged: the action
   runs at the planned coordinates. Changed: a template cut from the planner's
   frame around the target is looked for nearby, by normalized cross-correlation
   on grayscale, on the CPU. Found within the search window with a clear,
   unambiguous peak: the action runs at the tracked position and the move is
   audited. Not found, flat, ambiguous, or outside the window: the anchor is
   lost and the queue is flushed.
6. **Policy.** The risk class is the highest of what the action's shape, the
   model's declaration, the built-in rules and the reviewer imply. The policy
   engine runs synchronously: allow injects at once, deny skips the action with
   a note, confirm pauses the queue and shows the existing card. Advise mode
   skips state-changing actions.
7. **Budget.** The per-minute limit and the action ceiling apply here; any
   ceiling reached flushes the queue, and the budget card follows at the plan
   boundary.

After an injected action the executor waits for the screen to settle, then
asks what the plan does next. A pointer action needs no further check here:
its own target is compared with the live frame. Typed text tolerates the
action before it having changed up to half the window, because a field taking
focus repaints a large part of a window and typing into it is what the plan
was for. A key press after the action changed a fifth of the window or more
is stopped: that is the pattern that matters, a confirmation dialog the
planner never saw, then Enter. The queue is flushed and the planner looks
again.

Drags run in parts. The platform moves, presses, steps and releases, and the
executor's cancel flag is checked before each part. A cancelled drag returns
the pointer to where it started and releases there, so most drop targets see
no drop.

### Flushing

A flush is one audit record (`flush`) with its reason, the action it stopped
at, how many actions were dropped, and the step number. Reasons: `steer`,
`stop`, `paused`, `pointer`, `focus`, `lost_anchor`, `screen_changed`,
`budget`. A steer that cancels a model call is recorded with the phase it
interrupted (`planning`). After a flush the loop returns to the planner with
the newest frame and a note that says what happened. The new plan is a new step: reviewed
again, gated again.

A steer that arrives while the planner is thinking cancels that model call.
The reply is never executed; the next request already carries the steer, and
the plan it produces is reviewed against it. This is the one case where the
turn loop behaves differently: there the reply was kept and the steer read
after it.

### What did not change

Provenance and admission, the risk classes, the gates, the reviewer that fails
closed, the per-minute and step and time and cost budgets, step mode, pause
and resume, the hash-chained trail with redaction, and the endpoint rules are
the same code for both loops. The agent tests run against both.

One budget was added: `limits.max_actions` (default 120), a ceiling on
injected actions per task. A plan can carry eight actions where a step used to
carry one or two, so the step count alone bounds a task less tightly than it
did.

## The protocol

The control socket keeps every command and event. `steer` and `run` while a
task runs already reached the agent as `UserEvent::Steer`; in stream mode the
executor reads the channel before every action, so the instruction lands
within one action instead of after the step.

`Update::Status` has one optional field, `stream`: `{ "phase": "planning" |
"acting", "queued": <actions left>, "plan": <actions in the plan> }`. It is
left out when absent, so an older window sees the same bytes as before, and a
newer one can show how far a plan has got.

## What is measured, and where

`cargo run -p wingsuit-core --example cadence --release` runs one scripted
scenario through both loops on the fake platform, with zero model latency and
with 2.5 s per call, at both speeds, and prints ms per action. `wingsuit demo`
prints how many actions each model call bought. The numbers and their method
are in the README's Speed section; everything there is the fake platform or
the demo, not a live desktop. In short: wingsuit's own cost per action is the
same in both loops (48 ms at fast, 158 at balanced, mostly the speed setting's
pacing and settle time); with a model that takes 2.5 s per call the stream
loop acts 4.3 times sooner per action, because it makes a quarter of a call
per action instead of 1.12.

## Not verified

The stream loop has not run on a live Plasma session. Verified without the
desktop: the ring, the pump, the grounder, the executor and every flush reason
on the fake platform (unit and integration tests), and the cursor feed and
the bridge on a real compositor (`dev/nested-kwin.sh`, KWin 6.7, virtual
output). Not verified anywhere real: the pump against PipeWire frames, the
split drag over libei, and the click cadence on a live desktop. The README's
status table says so per row.
