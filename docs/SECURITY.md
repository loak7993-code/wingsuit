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
| Screen content | never | never |

Two consequences worth spelling out:

- A voice heard by an open microphone (the "Acoustic Cascade" scenario) cannot
  start anything. If you steer a running task by unverified voice, the actions
  that follow are reviewed by the second model and gated actions ask you again
  even if you approved that kind of action earlier in the task.
- Nothing the model read on screen can elevate its own permissions. The prompt
  forbids following screen instructions, the reviewer is asked to look for it,
  and the policy engine ignores any "approval" that did not come from you.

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
it. It fails closed: an unreachable reviewer, or one that answers outside the
expected format, turns into "ask the operator", never into "allow".

The built-in rules always run and need no model.

## 5. Frames

- With `privacy.scope = "active-window"` the model sees only the focused
  window, mapped from the compositor's own geometry. Other windows are blanked
  before that (`mask_other_windows`).
- Frames go only to the endpoint you configured. `providers.allow_cloud = false`
  keeps them on the machine; `providers.allowed_hosts` names the only hosts
  allowed to receive them.
- wingsuit's own windows (the chat window, the bubble) are always blanked, and
  a click that would land on one is refused instead of sent.
- Frames are never written to disk unless you set `audit.screenshots`.

## 6. Watching and interrupting

- Speed: `deliberate`, `balanced` or `fast`, which sets the minimum interval
  between injected inputs and how long the agent waits for the screen to settle.
- Step mode confirms every step before it runs.
- Pause and Resume from the overlay, `wingsuit pause`, or a shortcut you bind.
- If the pixels under a click target changed since the model looked, the
  action is dropped and the model looks again.
- If the compositor reports that the pointer is not where the agent left it,
  the task pauses until you resume.
- `wingsuit stop` and the overlay's Stop button end the task immediately.
- The chat window and the bubble are clients of the same local socket as the
  command line (`$XDG_RUNTIME_DIR/wingsuit.sock`, writable by your user only).
  They can send tasks, pause, stop and answer a waiting decision; whoever
  answers first, the overlay or a client, decides. Only one session can run at
  a time: a second `wingsuit listen` steps aside.

## 7. Budgets

A task stops and asks before exceeding `max_steps`, `max_seconds`, `max_cost_usd`
(only when prices are configured) or `max_actions_per_minute`. Extending is your
decision, not the model's.

## 8. Audit trail

Each decision is one JSON line in
`~/.local/state/wingsuit/audit/`: the request, the model's reply, the
reviewer's verdict, the policy decision, the injected action with its latency,
and the task summary. Every line carries the SHA-256 of the previous line, so
an edit or a deletion between two lines is visible to `wingsuit audit verify`.
Secrets matching the configured patterns are replaced with `[REDACTED]`. The trail
is local only.

## 9. Managed policy

An administrator can place a policy at `/etc/xdg/wingsuit/policy.toml`. It can
only tighten the user's settings; see [managed-policy.example.toml](managed-policy.example.toml).
Set `WINGSUIT_MANAGED_POLICY=/path` to point at a different file.

## What this does not protect against

- A model that is confidently wrong about what a button does. The gates catch
  classes of action, not intent; keep `send`, `purchase` and `delete` at
  `confirm`.
- Endpoints that log your frames. Use a local endpoint or read your provider's
  data policy.
- Key injection is typed through a US key table. Other layouts may produce
  the wrong characters for symbols; the agent stops when it meets a character
  it cannot type rather than guessing.
- Keyboard injection has not yet been verified on a live desktop; see the
  status table in the README.
