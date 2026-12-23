# Why the chat window and the bubble look the way they do

The direction is the logo: a pilot in a wingsuit diving at a horizon that runs from
deep blue to amber. The windows are read as the instrument panel for that flight.
Dial: ENERGY 2 / RHYTHM 2 / MOTION 2.

Every colour is picked in `views::Palette` by measured contrast, never by eye, and
`views::tests` asserts the result. The file is the record; this page says why.

| Decision | Reason |
|---|---|
| One rail along the top instead of a header: mark, state, what the is doing, Pause and Stop | The old header clipped Stop at 440 pt. The state and the controls belong on one line. |
| Pause and Stop appear only while a task runs | A control that can do nothing should not be on screen. |
| Stop is the one red control in the app | It is the kill switch. It has to be found in peripheral vision while the agent drives the mouse. |
| Horizon amber means one thing: the agent needs you | Decisions deserve a signal of their own, apart from "you" and apart from Stop. |
| Both sides speak in bubbles of the same proportions: yours solid blue with white text, the agent's on the raised surface, each with one tight corner on its own side | Two sides of one conversation should carry the same weight. With the agent's lines as plain text, tall boxes on one side faced flat lines on the other. |
| A bubble is eight points above and below a line and fourteen inside each end | About one and three quarter lines tall for one line, the proportion chat apps share. Eleven around made it chubby and, with an outline, read like a disabled input field. |
| The quick bubble's window is exactly as tall as what it holds | Room to spare under the input read as a mistake, not as breathing space. |
| A question docks above the composer | A pending question is not history. It must never scroll out of sight. |
| Approve and Deny are the same button with different words | In a tool that gates risky actions, "Allow" must not be the one that shines. |
| Second-row choices are muted pills that hug their words | They are still controls, so they show an edge; they are not the answer, so they do not shout. |
| Send is a bare muted glyph until there is something to send | The accent appears only where the button can act. |
| The focus ring is the accent, and Enter presses whatever has focus | What can be reached by Tab must be pressable too. Rune leaves Enter to the app to switch on. |
| The hotkey line leaves once the hotkey is bound | A one-time setup action should not hold a row for ever. |
| "Connecting" is a different state from "The session is not running" | Every launch used to flash an error for its first seconds. |
| Dots while the agent is on it; rows rise in; the question springs in | The window is alive while the agent works and still when it does not. Reduce Motion holds the dots and fades the rest. |
| Inter (Rune's own face) | It is what the contrast, wrapping and hinting were measured with; no second font to download. |
| 440x600, no smaller than 340x480; below 400 wide the rail drops the headline | The rail must never be the thing that breaks. |

## Motion

Dial: MOTION 2. Nothing moves unless it is telling you something. The one loop is the
typing dots, and they run only while the agent is on it. Reduce Motion lands every
one-shot and turns every transition into a short fade.

| Animation | What it is for |
|---|---|
| The readout dissolves from one state to the next, and the dot blinks once | A state change is the main event on this instrument. A counter roll was tried first; between two quick changes it left the rail blank and read as flicker. |
| Pause and Stop arrive from the edge of the rail | They belong to the edge they come from. |
| New lines rise in from their own side | Yours from the right, the agent's from the left. |
| A new line from the agent arrives tinted and settles to the surface; on coming back after a task, the lines that arrived while away do the same | "This is what is new", found before anything else. Nothing is marked on the first look: history is not news. A highlight box was tried first and read as a badly fitted bubble. |
| The sign that the agent is on it is an agent's bubble one line tall, holding three dots where words would go | It is the agent, about to speak. A round pill with faint dots read as a button. Each dot is its own square element: Rune stretches a dot grid to its box, and one wide grid smeared them sideways. |
| The sign that the agent is on it pops in | A small arrival for a small element. |
| The question docks a beat after the composer has moved, then unfolds: title, details, answers | Nobody reaches a button before reading the question. Shown at once, it drew over the composer for a few frames. |
| Send morphs from a bare glyph into the accent as the first letter lands, and back after sending | The accent appears only where the button can act. |
| The empty state introduces itself: mark, title, body | The first run. |
| The bubble arrives up from the bottom edge when summoned, and folds away before its window closes | A type-and-go pill should come and go. |

Two facts about Rune shaped this. A change that no input of the window caused lands at
once unless a handler asks otherwise: the session's news needs `tx.animated()` from the
poll, or agent lines simply appear. And an entrance on the window's first frame lands at
once, so arrivals that fall on that frame (the empty state, the bubble at launch) are
delayed one-shot sequences instead.

A test checks every text and fill pair in both themes, that nothing leaves the window
at its smallest size in either theme, that Approve and Deny are the same size, and that
the typed task, the docked question and each answer reach the session.
