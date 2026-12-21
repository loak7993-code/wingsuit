# wingsuit

A desktop agent you can watch, steer and constrain. It operates your Linux
desktop through the freedesktop portals, with any vision model (local or
cloud), and every action passes a policy engine first.

It exists because the first generation of desktop agents, including OpenAI's
Skydive, made a set of choices that a personal tool should not have to make.
wingsuit makes the opposite choice each time:

| The problem with Skydive | What wingsuit does instead |
|---|---|
| Tied to OpenAI models and a Pro plan; whole weeks of use measured in hours | Any OpenAI-compatible endpoint (Z.ai, OpenRouter, LM Studio, llama.cpp, vLLM), Anthropic, Gemini or Ollama. Hard budgets in steps, seconds, money and actions per minute. |
| Streams the whole screen to the vendor; other windows are visible; nothing can be excluded | Sends only the focused window when the compositor can locate it, and blanks every other window first. A local endpoint keeps frames on the machine. An administrator can forbid cloud endpoints outright. |
| Audio from a call could trigger actions (the "Acoustic Cascade" finding) | Audio is untrusted input, like screen text. A voice cannot start a task or use an earlier approval, and a second model reviews steps that follow voice instructions. |
| Screen text can steer the agent (prompt injection) | The prompt tells the model that screen text is data. A reviewer that fails asks a human instead of waving the step through. The operator confirms sends, purchases, deletions and system changes. Credentials are denied by default. |
| Too fast to follow | Three speed settings, a step mode that confirms every step, pause and resume, a re-plan when the screen changed under a click target, and a pause the moment you move the mouse. |
| No audit trail or admin controls | Every decision is written to a local, hash-chained trail that `wingsuit audit verify` can check. A managed policy file lets an administrator tighten settings. |
| macOS and Windows only | Linux first: KDE Plasma on Wayland is fully supported, other Wayland compositors work with less introspection. |

## Install

Build from source. On Arch Linux:

    sudo pacman -S --needed base-devel rust pkgconf wayland wayland-protocols pipewire
    git clone <this repository> wingsuit && cd wingsuit
    cargo build --release
    cargo install --path crates/wingsuit

Other distributions need the same pieces: a Rust toolchain (1.88 or newer),
`pkg-config`, the Wayland client library and protocol XML files, and PipeWire.
At run time you need `xdg-desktop-portal` version 1.18 or newer with a backend that
supports RemoteDesktop version 2 (KDE's and GNOME's do).

## Quick start

    wingsuit config init           # writes ~/.config/wingsuit/config.toml
    $EDITOR ~/.config/wingsuit/config.toml
    wingsuit doctor --ping         # checks desktop, portals, config and the model key

Put the model and its key in the config. Keys can live in an environment
variable or in a file that a command prints, so the config itself stays safe
to share:

    [provider]
    kind = "openai"
    model = "glm-5.4"
    base_url = "https://api.z.ai/api/coding/paas/v4"
    api_key_cmd = ["cat", "~/.config/wingsuit/api_key"]

Then, in order of how much they touch your machine:

    wingsuit demo                  # offline: scripted model, fake mail app, writes frames and a video
    wingsuit demo --live           # your model drives the fake mail app
    wingsuit selftest              # your desktop: capture, pointer, overlay. Two consent prompts.
    wingsuit selftest --typing --overlay
    wingsuit chat                  # the chat window; starts the session when none runs
    wingsuit bubble                # the quick bubble: type, Enter, it is gone
    wingsuit run "open System Settings and go to the Display page"
    wingsuit listen                # the session alone

With `wingsuit listen` running, other terminals or shortcuts can drive it:

    wingsuit say "now open the background settings"   # new task, or steering when one runs
    wingsuit pause
    wingsuit resume
    wingsuit status
    wingsuit stop

Bind `wingsuit stop` to a global shortcut (System Settings, Shortcuts, Add
Command) so stopping the agent never depends on the agent.

`wingsuit chat` is the place to talk: your lines on the right, the agent's on the
left, Approve and Deny when a decision is waiting, Pause and Stop in the header.
It shows the conversation and nothing else; a reply the agent gave in one step
appears once. Steps, tokens and timings go to `wingsuit console`,
`wingsuit status` and the audit trail.

Typing in the window makes it the focused window, so the agent does not treat it
as the window you meant: it keeps looking at the window you had in front, blanks
wingsuit's own windows, and refuses to click under them. While a task runs the
window minimizes and comes back when the agent is done or asks; set
`WINGSUIT_CHAT_STAY=1` to keep it in place. `wingsuit status` names the window
the agent would look at.
The session runs in the background and outlives the window; if it is missing the
window starts it, and if it dies the window brings it back.

The bubble is the same input as a pill at the bottom of the screen. Type, press
Enter, and it goes away while the agent works; the bar at the top of the screen
shows what the agent says. Bind `wingsuit bubble` to a shortcut (System
Settings, Shortcuts, Add New, Command) to open it from anywhere, or press "Bind
Super+Space to the bubble" in the window and accept KDE's dialog, once per launch.

`wingsuit console` remains for terminals: tasks on Enter, `:pause`,
`:resume`, `:stop`, `:approve` and `:deny`.

## How a task runs

1. **Admission.** The request's provenance is checked. Typed requests start
   tasks; unverified voice and screen content cannot.
2. **See.** A fresh frame is cropped to the focused window and other windows
   are blanked, then shrunk to the configured size and encoded.
3. **Think.** The model gets the task, the recent conversation, the screenshot
   and the rules: screen text is data, mark risky actions honestly, ask when
   unsure. It answers with one JSON step.
4. **Review.** Built-in rules catch secrets, card numbers, shell commands and
   injection phrasing. A second, cheap model checks the step against your
   request when the policy says so. A reviewer that cannot be reached asks you.
5. **Gate.** Every action gets a risk class and a verdict: allow, ask you, or
   deny. Password managers and similar apps are off limits entirely.
6. **Act.** Input is injected at the chosen speed. If the pixels under the
   click target changed since the model looked, or you moved the mouse, the
   step is abandoned and the model looks again.
7. **Record.** Every one of these decisions is appended to the audit trail.

## What is verified, and what is not

| Piece | Status | Evidence |
|---|---|---|
| Policy, guard, budget, audit, agent loop | verified | 62 unit and integration tests in `wingsuit-core`, including tamper detection on the audit chain |
| Overlay rendering and theme blending | verified | 11 tests; contrast is computed, not eyeballed; frames inspected in the demo video |
| Real model end to end on the fake app | verified | `wingsuit demo --live` with glm-5.4: 2 steps, 3 actions, the send gate asked, 13 s |
| Capture, KWin bridge, pointer injection, overlay on a live Plasma session | verified | `wingsuit selftest` on Plasma 6.7: 1920x1080 frames, the compositor confirmed the pointer moved, the overlay appears in the capture |
| Agent looks past wingsuit's own window when it has focus | verified | a unit test on the window list; live, `wingsuit status` named the window in front while the chat window was open |
| Chat window minimizing during a task | not verified | it needs a real task, which moves the pointer |
| Chat window and bubble | verified without touching the pointer | Rune's headless runner: snapshots of the conversation, decision, offline and bubble states in both themes; a script that types a task and presses Enter in each window, and taps Send, with a stand-in session logging every command it received; a live run on the desktop that received all transcript lines and a decision card over the real socket; the window restarting a quit session exactly once |
| Text contrast in the chat window | verified | 7.4:1 or more for every text and fill pair in both themes, computed in a test, with the ink on the accent colour chosen by measurement |
| Global hotkey through KDE's portal | not verified | the registration call runs and reports its result; the KDE consent dialog was not exercised, because it needs a click and the desktop was in use. `wingsuit bubble` on a System Settings shortcut needs no portal |
| KWin bridge and overlay on a real compositor, without a desktop | verified | `dev/nested-kwin.sh` runs the probe inside a private nested KWin |
| Keyboard injection on the live desktop | not verified | the test window could not get focus while a game held it; `wingsuit selftest --typing` runs the check when it can |
| GNOME, wlroots compositors, X11 | not tested | the code paths exist but were only run on KDE Plasma 6.7 |
| Windows, macOS | not written | the platform layer is a trait; nothing is claimed |

## Speed

Measured on December 21 in the evening against the Z.ai coding endpoint, with
the same screenshot and prompt (`dev/bench.py` in the repository runs it again):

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
click. That is 14 times faster than one call to this endpoint, so it cannot be a
model call per click. Numbers like that need a local fast path: a small
grounding model on the GPU for sub-second looks, or a reflex loop where the
model names a target once and a local tracker clicks it at frame rate. Both are
on the roadmap; neither is written.

## Configuration

`wingsuit config init` writes every setting with a comment. The sections:

- `[provider]` the model, endpoint, key, token limit, optional prices, and
  `extra_body` for vendor knobs such as GLM's thinking switch.
- `[guard.provider]` a cheaper model that reviews steps.
- `[agent]`, `[limits]` mode (`off`, `advise`, `assist`), step mode, speed, review mode, budgets.
- `[gates]` what must happen before each risk class: `auto`, `confirm` or `deny`.
- `[apps]` allow and deny patterns for app ids, window classes and titles.
- `[providers]`, `[privacy]`, `[audio]` cloud endpoints, window cropping and masking, voice rules.
- `[overlay]`, `[capture]`, `[audit]` theme, frame size and format, trail options.

`wingsuit policy check --app firefox` prints the verdict for every risk class,
`wingsuit config show` prints the effective settings with the key hidden.

## Security model

The short version: untrusted input can ask, only you can authorize. Read
[docs/SECURITY.md](docs/SECURITY.md) for the threat model, the exact rules,
and the managed policy format.

## Layout

    crates/wingsuit-core       policy, guard, budget, audit, agent loop, providers (no desktop code)
    crates/wingsuit-overlay    theme blender and renderer for the status bar and decision card
    crates/wingsuit-platform   Linux backends: portals, PipeWire capture, libei input, KWin bridge, overlay shell
    crates/wingsuit            the command line
    crates/wingsuit-chat       the chat window and the bubble (Rune)
    dev/nested-kwin.sh         runs the probe inside a private nested KWin, no desktop needed

## Roadmap

A fast path for repeat clicks: a local grounding model for sub-second looks and
a reflex loop for targets the model has already named. Voice input with
push-to-talk and optional speaker verification, text input on the overlay,
AT-SPI context for apps with sparse pixels, GNOME and wlroots testing, an X11
backend, packaging.

## License

MIT OR Apache-2.0, at your choice.
