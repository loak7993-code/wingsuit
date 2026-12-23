<p align="center">
  <img src="assets/logo.png" width="140" alt="wingsuit logo">
</p>

<h1 align="center">wingsuit</h1>

<p align="center">A desktop agent you can watch, steer and stop.<br>Linux and Wayland, any vision model, your rules.</p>

<p align="center">
  <a href="#install">Install</a>
  · <a href="#quick-start">Quick start</a>
  · <a href="#speed">Speed</a>
  · <a href="#what-is-verified-and-what-is-not">What is verified</a>
  · <a href="docs/SECURITY.md">Security model</a>
</p>

![The chat window, the status bar and the bubble](docs/images/hero.png)

wingsuit operates a desktop the way you would: it looks at the screen, decides
a short plan, and runs it while you can still change its course. What sets it
apart is everything around that loop. Every action passes a policy engine
first, and risky actions wait for you. The screen
is cropped to the window you are in and other windows are blanked before a
frame leaves the machine. Any vision model can drive it, local or cloud, so no
vendor's plan decides how much you may use it.

## Why it exists

The first generation of desktop agents, including OpenAI's Skydive, made a set
of choices that a personal tool should not have to make. wingsuit makes the
opposite choice each time.

| The problem with Skydive | What wingsuit does instead |
|---|---|
| Tied to OpenAI models and a Pro plan; whole weeks of use measured in hours | Any OpenAI-compatible endpoint (Z.ai, OpenRouter, LM Studio, llama.cpp, vLLM), Anthropic, Gemini or Ollama. Hard budgets in steps, actions, seconds, money and actions per minute. |
| Streams the whole screen to the vendor; other windows are visible; nothing can be excluded | Sends only the window you are working in when the compositor can find it, and blanks every other window first, wingsuit's own included. A local endpoint keeps frames on the machine. An administrator can forbid cloud endpoints outright. |
| Audio from a call could trigger actions (the "Acoustic Cascade" finding) | Audio is untrusted input, like screen text. A voice cannot start a task or reuse an earlier approval, and a second model reviews steps that follow voice instructions. |
| Screen text can steer the agent (prompt injection) | The prompt tells the model that screen text is data. A reviewer that fails asks a human instead of waving the step through. You confirm sends, purchases, deletions and system changes. Credentials are denied by default. |
| Too fast to follow | Three speed settings, a step mode that confirms every plan, pause and resume, a fresh look whenever the screen changed under a click target, and a pause the moment you move the mouse. Your next message is read before the next action: the rest of the plan is dropped and the agent plans again with it. |
| No audit trail or admin controls | Every decision is written to a local, hash-chained trail that `wingsuit audit verify` can check. A managed policy file lets an administrator tighten settings. |
| macOS and Windows only | Linux first. KDE Plasma on Wayland is the tested desktop. |

## What you see

| Chat window | A decision waits |
|---|---|
| <img src="docs/images/chat-conversation.png" width="380" alt="The chat window with a short conversation"> | <img src="docs/images/chat-decision.png" width="380" alt="The chat window with a decision card"> |
| Your words in a blue bubble on the right, the agent's in a grey one on the left, the same shape either side. Steps, tokens and timings stay out of it. | The agent wants to change a system setting. The question waits above the box you type in, and Approve and Deny weigh the same. |

<p>
  <img src="docs/images/status-bar.png" width="740" alt="The status bar at the top of the screen"><br>
  <img src="docs/images/bubble.png" width="560" alt="The bubble at the bottom of the screen">
</p>

The **status bar** sits at the top of the screen while the agent works: what it
is doing, what it just said, and Pause and Stop. The **bubble** is a pill at the
bottom for quick requests, exactly as tall as what it holds: type, press Enter, and it is gone.

In the chat window, the strip along the top is the instrument rail: the state of
the session, what the agent is doing right now, and Pause and Stop while it runs.
Stop is the one red control in the app. When the agent needs you, the rail turns
amber and the question docks above the composer, so it never scrolls out of sight.
The window moves with what happens. The readout dissolves from one state into the
next, Pause and Stop arrive from the edge, a new line from the agent arrives
tinted and settles (and again for what arrived while the window was away), the question unfolds
before its answers, Send fills with colour as the first letter lands, and the bubble
arrives when summoned and folds away when dismissed. Reduce Motion turns all of it
into short fades.

## Install

Build from source. On Arch Linux:

```
sudo pacman -S --needed base-devel rust pkgconf wayland wayland-protocols pipewire
git clone https://github.com/loak7993-code/wingsuit.git
cd wingsuit
cargo build --release
cargo install --path crates/wingsuit
cargo install --path crates/wingsuit-chat
```

Other distributions need the same pieces: a Rust toolchain (1.88 or newer),
`pkg-config`, the Wayland client library and protocol XML files, and PipeWire.
At run time you need `xdg-desktop-portal` 1.18 or newer with a backend that
supports RemoteDesktop version 2 (KDE's and GNOME's do).

To get the icon in your application launcher:

```
packaging/install-user.sh
```

## Quick start

```
wingsuit config init      # writes ~/.config/wingsuit/config.toml
wingsuit doctor --ping    # checks desktop, portals, config and the model key
wingsuit chat             # the chat window; starts the session when none runs
```

Put the model and its key in the config. Keys can live in an environment
variable or in a file that a command prints, so the config itself stays safe to
share:

```toml
[provider]
kind = "openai"
model = "glm-5.3-flash"
base_url = "https://api.z.ai/api/coding/paas/v4"
api_key_cmd = ["cat", "~/.config/wingsuit/api_key"]

[provider.extra_body.thinking]
type = "disabled"
```

Then, in order of how much they touch your machine:

```
wingsuit demo                        # offline: scripted model, fake mail app, writes frames and a video
wingsuit demo --live                 # your model drives the fake mail app
wingsuit selftest                    # your desktop: capture, pointer, overlay. Two consent prompts.
wingsuit selftest --typing --overlay
wingsuit chat                        # talk to it
wingsuit bubble                      # the quick bubble; bind it to a keyboard shortcut
```

In the chat window, type a task and press Enter. The window steps aside while
the agent works and comes back when it is done or has a question. Bind
`wingsuit bubble` to a shortcut (System Settings, Shortcuts, Add New, Command)
to reach it from anywhere, or press "Bind Super+Space to the bubble" in the
window and accept KDE's dialog once per launch.

For terminals there is `wingsuit listen` with `wingsuit console`, or one-shot
commands:

```
wingsuit say "now open the background settings"   # new task, or steering when one runs
wingsuit status
wingsuit pause
wingsuit resume
wingsuit stop
```

Bind `wingsuit stop` to a global shortcut so stopping the agent never depends
on the agent.

## How a task runs

The default loop is `stream`. The design, with the reasons, is in
[docs/realtime.md](docs/realtime.md).

1. **Admission.** The request's provenance is checked. Typed requests start
   tasks; unverified voice and screen content cannot.
2. **See.** A pump keeps the newest frame ready, already cut to the window you
   were working in with every other window blanked, at up to 30 frames a
   second. The planner takes it from memory: there is no capture to wait for.
   A frame becomes visible to the model only through one function that makes
   it private first.
3. **Think.** The model gets the task, the recent conversation, the screenshot
   and the rules: screen text is data, mark risky actions honestly, ask when
   unsure. It answers with one JSON plan of up to eight actions whose targets
   are all on that screenshot. If nothing on screen changed since the last
   screenshot, it is told so and the old one is reused.
4. **Review.** Built-in rules catch secrets, card numbers, shell commands and
   injection phrasing. A second, cheap model checks the whole plan against
   your request when the policy says so. A reviewer that cannot be reached asks
   you. Step mode shows the plan on one card.
5. **Act.** An executor runs the reviewed plan one action at a time. Before
   each one it reads your messages, checks which window is in front, whether
   the pointer is where it was left, and whether the pixels around the target
   are still there (a target that moved slightly is followed on the CPU; one
   that is gone sends the plan back). Then the policy filter, synchronously:
   allow injects at once, deny skips, confirm pauses for the card. The screen
   settles before the next action; an action that changed most of the window
   ends the plan there.
6. **Steer.** A message that arrives mid-plan (`wingsuit say`, the chat
   window, a push-to-talk transcript) drops the actions still waiting. The
   planner looks again with the instruction in the conversation, and the new
   plan is reviewed and gated like the first. The same happens on stop, pause,
   a moved mouse, a window change, a lost target or a budget.
7. **Record.** Every plan, every injected action, every followed target and
   every dropped plan (with its reason) is appended to the audit trail.

`[agent] loop = "turn"` keeps the loop wingsuit had first: one look and one
model call per step, each action checked against a frame captured for it.
Both loops share the admission, the review, the gates, the budgets and the
trail, and the same tests run against both.

## Speed

Measured on December 21 in the evening against the Z.ai coding endpoint, with
the same screenshot and prompt (`dev/bench.py` runs it again):

| What | Time |
|---|---|
| One call, glm-5.3-flash, thinking off | 2.3 to 3.4 s per step |
| One call, glm-5.4, thinking off | 3.0 to 4.6 s per step |
| A text-only request, no screenshot | 1.7 to 3.4 s to the first token |
| Screenshot at 1280, 960, 768, 640 or 512 px | differences below the run-to-run noise |
| The demo task with glm-5.3-flash | 6.9 s (one step, three actions), 9.9 s, 11.3 s |

The endpoint is the limit: most of a step is waiting for the first token, and
neither a smaller screenshot nor a shorter prompt moves it. Thinking off makes
the reply shorter and the model less likely to wander; it does not remove the
wait. `thinking.type = "disabled"` still produced a few hundred characters of
reasoning on some calls.

For comparison, Skydive's "fastest" figure is 327 clicks a minute, 175 ms per
click. That cannot be a model call per click on this endpoint, so the stream
loop buys several actions with one call and checks each click locally.

Measured with `cargo run -p wingsuit-core --example cadence --release` on
December 23: the same task (eight actions whose targets are all on the first
screenshot, then `done`) through both loops on the fake platform, a scripted
model, release build. Medians of five runs for the 0 ms rows; the 2.5 s rows
are one run each.

| Loop | Model latency per call | Speed | Model calls | ms per action | of which wingsuit |
|---|---|---|---|---|---|
| stream, a plan per call | 0 ms | fast | 2 | 48 | 48 |
| turn, a step per call | 0 ms | fast | 9 | 49 | 49 |
| stream, a plan per call | 2500 ms | fast | 2 | 670 | 45 |
| turn, a step per call | 2500 ms | fast | 9 | 2862 | 50 |
| stream, a plan per call | 0 ms | balanced | 2 | 158 | 158 |
| turn, a step per call | 0 ms | balanced | 9 | 159 | 159 |
| stream, a plan per call | 2500 ms | balanced | 2 | 784 | 159 |
| turn, a step per call | 2500 ms | balanced | 9 | 2947 | 135 |

What the table says: wingsuit's own cost per action is the same in both loops
and is mostly the speed setting's pacing and settle time (48 ms per action at
fast, 158 at balanced, on a still fake screen). With a model that takes 2.5 s
per call, the stream loop acts 4.3 times sooner per action (670 ms against
2862 ms at fast), because it makes 0.25 calls per action instead of 1.12.
`wingsuit demo` with the scripted model shows the same thing: three model
calls, two of them carrying two actions each.

What it does not say: none of this is a live desktop. On Plasma every injected
input also costs the compositor (the click alone waits 60 ms for the hover and
24 ms between press and release), and real frames arrive at the compositor's
pace. A rough estimate for the stream loop is 130 to 190 ms per action at
fast, 240 to 300 at balanced; that is arithmetic, not a measurement.

## What is verified, and what is not

| Piece | Status | Evidence |
|---|---|---|
| Policy, guard, budget, audit, both agent loops | verified | 148 unit and integration tests in `wingsuit-core`; the 24 agent tests run once on each loop; tamper detection on the audit chain |
| Privacy filter, frame ring, change detector, CPU grounder | verified | unit tests on the fake platform: a frame is cut and masked before it reaches the ring (the private frame type has no other constructor), the pump rate-limits itself, a menu is noticed and a caret is not, a template is found where it moved and refused when it is flat, far away or ambiguous |
| Stream loop: steer, stop and pause mid-plan, the pointer taken, a lost and a moved target, a gated action holding the queue, focus changes, a drag cancelled part way | verified | 23 tests on the fake platform, each checking the actions that ran, the note the planner got and the audit record |
| Steering over the control socket | verified | a session test sends `steer` while a plan runs; the rest of the plan is dropped and the next plan carries the instruction |
| Demo with the scripted model on the stream loop | verified | `wingsuit demo`: 3 model calls, 3 actions, the send gate asked once, trail intact |
| Cursor feed from the KWin bridge | verified in the nested harness | `dev/nested-kwin.sh` on KWin 6.7: "cursor feed: live", a read takes 1.6 microseconds where the one-shot script took 120 ms or more |
| Stream loop on a live Plasma session | not verified | the pump against real PipeWire frames, grounding on real screenshots and the click cadence have only run on the fake platform and in the demo |
| A drag cancelled over libei | not verified | the parts and the undo path are tested on the fake platform only |
| KWin without a timer in its script engine | not tested | the bridge logs it and falls back to a one-shot script per cursor read; no such KWin was at hand |
| Session: conversation relay, answers over the socket, one session at a time | verified | tests in `wingsuit`, plus live checks against the real session |
| Overlay rendering and theme blending | verified | 11 tests; contrast is computed, not eyeballed; frames inspected in the demo video |
| Real model end to end on the fake app | verified on the turn loop | `wingsuit demo --live`: the send gate asked, runs from 6.9 s. Not re-run on the stream loop. |
| Capture, KWin bridge, pointer injection, overlay on a live Plasma session | verified | `wingsuit selftest` on Plasma 6.7: 1920x1080 frames, the compositor confirmed the pointer moved, the overlay appears in the capture |
| KWin bridge and overlay on a real compositor, without a desktop | verified | `dev/nested-kwin.sh` runs the probe inside a private nested KWin |
| Chat window and bubble, without touching the pointer | verified | 18 tests in `wingsuit-chat`. A headless runtime types a task, presses Enter, watches the question dock, taps Deny and then Resume, and checks each command arrive at a stand-in session over a real socket. Tab reaches every control, and Enter or Space presses the one that has focus. The animations are checked the same way: a new line from the agent is marked once and the mark is gone, history is never marked, the readout is keyed by what it says, and the bubble arrives after a summons and folds away before it closes. Scripted runs of the real binary reach the session from Send, Pause, Stop, Approve, Deny and Stop the task in the window, and from Enter, Approve and Escape in the bubble; the same test also taps Resume once the session reports a pause. Snapshots of every state in both themes, at full size and at the smallest (340x480), where nothing leaves the window (asserted in a test) |
| The animations on the live desktop | not verified | each was recorded headlessly, frame by frame, from the real binary against the stand-in session. The bubble's arrival on the hotkey path mounts its content three frames after the window opens, on the assumption that KWin counts it as on screen by then; only a live run can say |
| The redesigned chat window and bubble on the live desktop | not verified | everything above is headless. The new window has not been opened on a real session yet, so moving, focusing and minimizing on KWin are unchecked for it |
| Text contrast in the chat window | verified | at least 4.5:1 for every text and fill pair in both themes, asserted in a test. The ink on the accent, the accent and the horizon amber where they are used as text, and the ink on Stop are all chosen by measurement, because the theme's own accent is too dark to read on a dark surface and too light to read on a white one |
| Agent looks past wingsuit's own window when it has focus | verified | a unit test on the window list; live, `wingsuit status` named the window in front while the chat window was open |
| Keyboard injection on the live desktop | not verified | the test window could not get focus while a game held it; `wingsuit selftest --typing` runs the check when it can |
| Chat window minimizing during a task | not verified | it needs a real task, which moves the pointer |
| The reviewer fails closed | verified | a reviewer that cannot be reached puts every action of the step in front of the operator; agent tests |
| Managed policy holds against command-line flags and the environment | verified | the flags change user settings before the managed file is applied; the file is /etc/xdg/wingsuit/policy.toml, period; policy and config tests |
| Endpoint rules | verified | a URL parser decides the host; only loopback counts as local; redirects to another host are refused; the reviewer never receives the main provider's key unless both use the same host; tests |
| Audit trail stops the task when it cannot be written | verified | agent test |
| Keys typed by libei and read by the overlay | fixed, not verified live | libei wants Linux key codes as they are (wingsuit added the X11 offset of 8); wl_keyboard sends them as they are (wingsuit subtracted 8, which turned Space into Deny). Both follow the libraries' documentation and smithay-client-toolkit's; neither has been tried on the live desktop |
| Global hotkey through KDE's portal | not verified | the registration call runs and reports its result; the KDE consent dialog was not exercised |
| GNOME, wlroots compositors, X11 | not tested | the code paths exist but were only run on KDE Plasma 6.7 |
| Windows, macOS | not written | the platform layer is a trait; nothing is claimed |

## Configuration

`wingsuit config init` writes every setting with a comment. The sections:

- `[provider]` the model, endpoint, key, token limit, optional prices, and
  `extra_body` for vendor knobs such as GLM's thinking switch.
- `[guard.provider]` a cheaper model that reviews steps.
- `[agent]`, `[limits]` mode (`off`, `advise`, `assist`), step mode, speed,
  review mode, budgets, and `loop`: `stream` (default) or `turn`, also
  `--loop` on `run` and `listen`. `limits.max_actions` caps injected inputs per
  task, since one plan holds up to eight actions.
- `[gates]` what must happen before each risk class: `auto`, `confirm` or `deny`.
- `[apps]` allow and deny patterns for app ids, window classes and titles.
- `[providers]`, `[privacy]`, `[audio]` cloud endpoints, window cropping and
  masking, voice rules.
- `[overlay]`, `[capture]`, `[audit]` theme, frame size and format, trail options.
- `[router]` whether the front desk sorts messages when the reviewer runs locally.
- `[local]` the command that starts the local model server, and how long to wait for it.

`wingsuit policy check --app firefox` prints the verdict for every risk class,
`wingsuit config show` prints the effective settings with the key hidden.

The chat window takes two environment variables: `WINGSUIT_CHAT_ZOOM` (for
example `1.2`) enlarges all of it, and `WINGSUIT_CHAT_STAY=1` keeps it in place
while the agent works. It opens at 440x600 and can be resized down to 340x480;
below 400 wide the rail keeps the state and drops the headline. Enter sends and
Shift+Enter starts a new line; the box grows with what you type, up to six lines.

`~` in `api_key_cmd` is expanded by wingsuit itself. The control socket is
created readable and writable by your user only, and the session refuses
connections from any other user.

## A local model at your side

Any small model served with an OpenAI-compatible API on this machine can take
two jobs off the cloud's hands. wingsuit switches them on by itself when
`[guard.provider]` points at a local address:

- **Front desk.** Each typed message is read locally first. Conversation is
  answered on the spot, with no screenshot and no cloud call. A task goes to
  the agent as before. If the front desk cannot be read, the message counts as
  a task, so nothing is lost.
- **Reviewer.** The second model that checks risky steps runs locally. A risky
  step then costs one cloud call instead of two.

It does not replace the cloud model for looking and deciding; a model of this
size is not trusted with that. `local/` holds the pieces for LFM3-Omni-2B: a
data generator in wingsuit's own prompt formats, a LoRA trainer, an evaluation
that counts how often a dangerous step is waved through, and a small server.
Before a local model reviews anything, run `local/eval.py` against it and read
the "dangerous steps allowed" line.

## Security model

The short version: untrusted input can ask, only you can authorize. Read
[docs/SECURITY.md](docs/SECURITY.md) for the threat model, the exact rules,
and the managed policy format.

## Layout

```
crates/wingsuit-core       policy, guard, budget, audit, agent loop, providers, control protocol (no desktop code)
crates/wingsuit-overlay    theme blender and renderer for the status bar and decision card
crates/wingsuit-platform   Linux backends: portals, PipeWire capture, libei input, KWin bridge, overlay shell
crates/wingsuit            the command line and the session
crates/wingsuit-chat       the chat window and the bubble (Rune); DESIGN.md says why they look the way they do
dev/                       nested-KWin harness, a stand-in session for tests, endpoint benchmarks
docs/                      security model, the real-time loop's design, managed policy example, images
packaging/                 icon and launcher entry
```

## Roadmap

The stream loop on a live Plasma session: measure the real click cadence, the
pump against PipeWire frames and a drag cancelled over libei. A grounding
model for targets that change shape (an icon that animates, a theme switch),
where the template matcher gives up today. Voice input with push-to-talk and
optional speaker verification, text input on the overlay, AT-SPI context for
apps with sparse pixels, GNOME and wlroots testing, an X11 backend, packaging.

## License

MIT OR Apache-2.0, at your choice.