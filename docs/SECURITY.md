# Security model

wingsuit assumes two things can go wrong with a desktop agent: the model can be
steered by something it read or heard, and the model can simply be wrong. Every
mechanism below exists for one of those two cases.

## 1. Provenance: untrusted input can ask, only you can authorize

Every request carries where it came from.

| Source | Can start a task | Can approve a gated action |
|---|---|---|
| Typed by you (`operator`) | yes | yes, per action or for the rest of the task |
| Voice, speaker not verified | no (unless `audio_can_authorize`) | no; it cannot reuse an earlier approval either |
| Voice, speaker verified | only with `trust_verified_voice` | same rule as unverified voice |
| Screen content | never | never; it cannot even add an instruction to a running task |

Three consequences worth spelling out:

- A voice heard by an open microphone (the "Acoustic Cascade" scenario) cannot
  start anything. If you steer a running task by unverified voice, the actions
  that follow are reviewed by the second model and gated actions ask you again
  even if you approved that kind of action earlier in the task.
- Nothing the model read on screen can elevate its own permissions. The prompt
  forbids following screen instructions, the reviewer is asked to look for it,
  and the policy engine ignores any "approval" that did not come from you. An
  instruction that claims to come from the screen is refused before the model
  ever sees it.
- A voice may steer a running task, but from then on the task stays untrusted
  for its rest: every following step gets the second review, gated actions ask
  again even if you approved that kind of action earlier, and your own later
  messages do not change that, because the voice's words are still in the
  conversation.

## 2. Risk classes and gates

Every action gets the highest risk implied by its shape, by what the model
declared, and by what the reviewer assigned:

| Class | Examples | Default gate |
|---|---|---|
| navigate | clicks, scrolling, key combos | auto |
| edit | typing, dragging | auto |
| send | messages, email, posts, form submits | confirm |
| purchase | orders, payments | confirm |
| delete | hard to undo | confirm |
| system | settings, installs, commands | confirm |
| credentials | passwords, keys, payment details | deny |

The model's own declaration is a floor, never a ceiling. The built-in rules
add risk on their own: a shift+delete combo is `delete`, a typed `rm -rf` is `system`, text that looks like a key, a
card number or a password assignment is `credentials`.

## 3. Apps

Deny patterns match the app id, the window class and the title. Password
managers and wallets are denied by default:

    1password*, bitwarden*, org.bitwarden.*, keepassxc*, org.keepassxc.*,
    kwallet*, enpass*, protonpass*, proton pass*, gnome-keyring*, secrets*, org.gnome.Secrets*

When a denied app has focus the agent pauses and sends no frame until focus
moves on. With `require_identity = true` it also refuses to act when the
focused app cannot be identified.

## 4. The reviewer

`[guard]` decides when a second model looks at a step: `always`, `on-risk` (the
default: first steps, state-changing actions, anything the rules flagged) or
`off`. The reviewer is told what you asked for and judges the step against
it. In the stream loop a step is a plan of up to eight actions; the reviewer
sees the whole plan once, before any of it runs, and anything that takes the
executor off that plan sends it back for a new plan and a new review. The
reviewer fails closed: an unreachable reviewer, or one that answers outside the
expected format, puts every action of the step in front of you, whatever the
gates say. Any finding against an action asks for a human, off task and
injected instructions included; a finding about the whole step, or an "ask"
with nothing to point at, does the same for every action.

The built-in rules always run and need no model.

## 5. Frames

- With `privacy.scope = "active-window"` the model sees only the focused
  window, mapped from the compositor's own geometry. Other windows are blanked
  before that (`mask_other_windows`).
- Frames go only to the endpoint you configured. `providers.allow_cloud = false`
  keeps them on the machine; `providers.allowed_hosts` names the only hosts
  allowed to receive them. The host comes from a real URL parse, so a
  backslash or an "@" cannot pass one host off as another; only a loopback
  address or `localhost` counts as local, and a string that does not parse
  counts as leaving the machine. A provider may redirect within its own host,
  never to another one.
- The reviewer's endpoint obeys the same rules, and it is checked when the
  session starts. The reviewer only receives the main provider's key when
  both talk to the same host.
- wingsuit's own windows (the chat window, the bubble) are always blanked, and
  a click that would land on one is refused instead of sent.
- Frames are never written to disk unless you set `audit.screenshots`.
- In the stream loop nothing downstream can hold an unmasked pixel: a captured
  frame becomes a private one in a single function that cuts it to the window
  and blanks the others, that type has no other constructor, and only it
  reaches the frame ring, the planner and the target tracker. The same two
  steps (`mask`, then `cut`) serve the turn loop.

## 6. Watching and interrupting

- Speed: `deliberate`, `balanced` or `fast`, which sets the minimum interval
  between injected inputs and how long the agent waits for the screen to settle.
- Step mode confirms every step before it runs.
- Pause and Resume from the overlay, `wingsuit pause`, or a shortcut you bind.
- If the pixels under a click target changed since the model looked, the
  action is dropped and the model looks again. In the stream loop a target
  that moved a little (up to 24 px, found again by matching the pixels around
  it) is followed; one that is gone is dropped, with the rest of the plan.
- In the stream loop (`[agent] loop = "stream"`, the default) the executor
  reads your instructions before every action. A steer (`wingsuit say`, a
  message from the chat window, a push-to-talk transcript) drops the actions
  still waiting, and the planner plans again with the new instruction, which
  is reviewed again. The same happens when you pause, when the pointer is not
  where the executor left it, when another window takes focus, when a key press
  would follow an action that changed a fifth of the window or more (typed
  text tolerates half: a field taking focus repaints a lot), and when a
  budget is reached. A steer that arrives while the planner is thinking
  cancels that model call; its reply is never run.
- If the compositor reports that the pointer is not where the agent left it,
  the task pauses until you resume.
- `wingsuit stop` and the overlay's Stop button end the task immediately.
- The chat window and the bubble are clients of the same local socket as the
  command line (`$XDG_RUNTIME_DIR/wingsuit.sock`, writable by your user only).
  They can send tasks, pause, stop and answer a waiting decision; whoever
  answers first, the overlay or a client, decides. A status update carries an
optional `stream` field (the phase, `planning` or `acting`, and how many
actions of the plan are left); it is left out when there is nothing to say,
so an older window reads the same bytes. Only one session can run at
  a time: a second `wingsuit listen` steps aside.

## 7. Budgets

A task stops and asks before exceeding `max_steps`, `max_seconds`, `max_cost_usd`
(only when prices are configured), `max_actions_per_minute` or `max_actions`
(injected inputs per task, 120 by default: a plan carries up to eight actions
where a step used to carry one). Extending is your decision, not the model's.

## 8. Audit trail

Each decision is one JSON line in
`~/.local/state/wingsuit/audit/`: the request, the model's reply, the
reviewer's verdict, the policy decision, the injected action with its latency,
and the task summary. Every line carries the SHA-256 of the previous line, so
an edit or a deletion between two lines is visible to `wingsuit audit verify`.
In the stream loop every reviewed plan and every flush is a record too: the
reason (`steer`, `stop`, `paused`, `pointer`, `focus`, `lost_anchor`,
`screen_changed`, `budget`), the action it stopped at and how many never ran,
and every click that followed a moved target.
Secrets are replaced with `[REDACTED]`, and the patterns are the same list the
built-in rule check uses (passwords and keys, private key blocks, tokens of
the common cloud providers, card numbers), so the trail cannot record what the
check would have caught. A task stops the moment a record cannot be written:
an agent that cannot be audited does not act. The trail is local only.

## 8b. The control socket

The session listens on a Unix socket in your runtime directory, created with
mode 0600. Without a runtime directory it goes into a directory only you can
enter, never into `/tmp`. Every connection is checked against the kernel's
record of the connecting process: another user's process is refused.

## 9. Managed policy

An administrator can place a policy at `/etc/xdg/wingsuit/policy.toml`. It can
only tighten the user's settings; see [managed-policy.example.toml](managed-policy.example.toml).
The path is fixed: `XDG_CONFIG_DIRS` is not consulted, so a user cannot point
elsewhere with an environment variable. `WINGSUIT_MANAGED_POLICY=/path` names
an extra file for tests and unusual layouts, and it counts only when root owns
that file and nobody else can write it.

Command-line flags change the user's settings before the managed file is
applied, so `--advise`, `--step` and the rest can only tighten further. The
managed `max_cost_usd` caps the user's budget, and `audio_can_authorize =
false` silences verified voices as well.

## What this does not protect against

- A model that is confidently wrong about what a button does. The gates catch
  classes of action, not intent; keep `send`, `purchase` and `delete` at
  `confirm`.
- A plan's later actions, decided from an earlier screenshot. The executor
  checks the target of every click against the live frame and drops the plan
  when the screen is not what was planned for, but it cannot tell a click
  that is wrong in the same place from one that is right; the reviewer and
  the gates are what stand between a bad plan and your data.
- Endpoints that log your frames. Use a local endpoint or read your provider's
  data policy.
- Key injection is typed through a US key table. Other layouts may produce
  the wrong characters for symbols; the agent stops when it meets a character
  it cannot type rather than guessing.
- Keyboard injection has not yet been verified on a live desktop; see the
  status table in the README.
