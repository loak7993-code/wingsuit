# Onboarding: the first run, as the user sees it

A stranger runs one line, answers a few questions with Enter, and has wingsuit
in the applications menu with a working model key. This file is the plan the
code follows: the two screens, in order. When the code and this file disagree,
the transcript at the end of `packaging/install.sh --dry-run` and of
`wingsuit onboard --yes` wins, and this file is wrong.

The words stay plain. The owner had "steps" and "meters" removed from the
chat window on purpose, so the wizard says "a short plan" and "a look", never
a step count or a meter.

## Screen 1: the installer

`packaging/install.sh` is one bash file, run from a checkout or piped from
`curl`. It installs into the home directory without sudo, prints at most one
screen per part, and never asks a question itself: the choices are its flags
and the wizard's questions.

```
wingsuit installer: Arch Linux, x86_64, glibc. Into your home directory, no sudo.

1/5  Getting wingsuit
     downloading the prebuilt build (about 20 MB)
     https://github.com/loak7993-code/wingsuit/releases/latest/download/wingsuit-x86_64-gnu.tar.gz
     checksum ok

2/5  Installing into ~/.local/opt/wingsuit
     commands: ~/.local/bin/wingsuit and ~/.local/bin/wingsuit-chat
     ~/.local/bin is not on your PATH yet. Add this line to ~/.bashrc:
       export PATH="$HOME/.local/bin:$PATH"

3/5  Applications menu, icon and desktop launcher
     ~/.local/share/applications/wingsuit-chat.desktop
     ~/Desktop/wingsuit-chat.desktop

4/5  Setup
     <screen 2>

5/5  Starting the chat window
     from now on: wingsuit chat
```

Without a prebuilt build (a new architecture, a release that is not there yet,
or `--from-source`) part 1 becomes:

```
1/5  Getting wingsuit
     no prebuilt build for x86_64-musl: building from source
     About 10 to 30 minutes on a recent machine, longer on an older one.
     Compiling wingsuit and its chat window...
```

When a build dependency is missing the installer stops before it starts and
names the command for the detected distribution, for example:

```
Building from source needs: pkg-config, libpipewire-0.3-dev. On Debian, run:
  sudo apt install build-essential pkg-config libpipewire-0.3-dev libwayland-dev wayland-protocols libxkbcommon-dev libvulkan1 mesa-vulkan-drivers
then run this installer again.
```

Flags: `--yes` (every default, no wizard questions), `--prefix DIR`,
`--version TAG`, `--from-source`, `--desktop-shortcut` /
`--no-desktop-shortcut`, `--autostart` / `--no-autostart`, `--no-onboard`,
`--no-launch`, `--dry-run`, `--uninstall` (with `--purge` to take the
settings, key, models and record of tasks too).

## Screen 2: the wizard (`wingsuit onboard`)

Eight parts, one question on a line, Enter takes the default in brackets.
Colour only on a terminal. The whole thing is two screens; a second run skips
what is done. The transcript below is the KDE Plasma default path with every
answer typed in, so it shows each question once.

```
wingsuit setup, 1 of 8: what it is

  wingsuit operates your desktop the way you would: it looks at the screen,
  decides a short plan and runs it while you watch.
  You can pause, steer or stop it at any time.

  It asks you first before it:
  - sends a message, buys something or deletes anything
  - changes a system setting or runs a command
  It never types a password and never opens a password manager.
  Only the window you are working in is sent to the model, with every other
  window blanked out first.

2 of 8: your desktop

  Wayland session, KDE Plasma 6.7 (KWin 6.7.4)
  [ok] screen sharing and input: xdg-desktop-portal-kde 6.7.4
  [ok] screen frames: pipewire 1.2.7
  Ready. KDE asks for permission the first time wingsuit looks at the screen.

3 of 8: the model

  Wrote ~/.config/wingsuit/config.toml, every setting explained.
  Who provides the model that looks and decides?
    1 Z.ai GLM (default)    2 OpenAI    3 Anthropic    4 Gemini
    5 OpenRouter            6 Ollama, on this machine    7 another endpoint
  Provider [1]:
  Model [glm-5.3-flash]:
  API key (hidden while you type):
  [ok] the key works: the model answered in 812 ms
  Saved in ~/.config/wingsuit/api_key, readable by you only.

4 of 8: local models, optional

  Two small models can run on your own machine next to the cloud one:
  - a greeting is answered on the spot, with no screenshot and no cloud call
  - "where is the Send button" is answered in under a second
  They take about 5 GB of download and 5.5 GB of video memory.
  Download them now? [y/N]

5 of 8: desktop integration

  [ok] applications menu entry and icon
  Add a launcher to the desktop? [Y/n]
  [ok] ~/Desktop/wingsuit-chat.desktop
  Start wingsuit when you log in? [y/N]
  For a shortcut from anywhere: press "Bind Super+Space" in the chat window
  and accept KDE's dialog once.

6 of 8: checks (nothing moves)

  [ok] settings: ~/.config/wingsuit/config.toml
  [ok] desktop: Wayland, KDE Plasma 6.7, screen sharing and input ready
  [ok] model: glm-5.3-flash at Z.ai

7 of 8: desktop self test

  It shares the screen and moves the pointer once in a small square.
  Run it now? [y/N]  (any time later: wingsuit selftest)

8 of 8: done

  Start:        wingsuit chat
  Settings:     ~/.config/wingsuit/config.toml
  Key:          ~/.config/wingsuit/api_key
  Models:       ~/.local/share/wingsuit/models
  Record:       ~/.local/state/wingsuit/audit
  Other loop:   [agent] loop = "turn" in the settings, one look per action
  Remove:       sh ~/.local/opt/wingsuit/install.sh --uninstall
```

## What changes on the way

**Part 2, the verdict.** Three outcomes, each in plain words.

- Ready: the line above.
- Fixable (missing packages, or the portal is installed and not running):
  the pieces that are missing, then the exact command for the detected
  distribution, then "log out and in, then run: wingsuit onboard". The wizard
  goes on, because everything after part 2 is still worth doing.
- Not supported yet: GNOME and wlroots compositors (sway, Hyprland) cannot
  receive wingsuit's input today, and X11 is not supported. The wizard says
  which case it found and asks one question: "Continue anyway with the model
  and the settings? [y/N]". Enter stops it with exit code 3 and nothing
  written.

**Part 3, the key.** Typed blind. It goes into `~/.config/wingsuit/api_key`
(mode 0600) and the settings point at it with `api_key_cmd`; the wizard
never prints it. "Skip the key for now" is an empty answer. A key that is
already there is kept unless the user asks to replace it.

**Part 4, local models.** The default is no. A yes leads to: find
`llama-server`, or offer to unpack llama.cpp's own build into
`~/.local/opt/wingsuit/llama.cpp` without sudo; check free disk and video
memory; download four files (two models and their two vision halves) into
`~/.local/share/wingsuit/models/` with sha256 checks, resuming a broken
download where it stopped; write `[router]`, `[where]` and `[local]` into
the settings; and say that the agent does not ask the "where" model yet.

**Part 5.** The launcher entry and the icon are always written. The desktop
launcher is written when the desktop folder exists (marked trusted the way
KDE and GNOME expect). Autostart is asked. With the installer's
`--no-desktop-shortcut` or `--autostart` flags the questions are already
answered.

**Part 7.** The self test moves the pointer, so it is the only thing in the
wizard that is off by default and is never run by `--yes`.

**`--yes`** takes every default: no key (nothing to type), no local models,
no autostart, a desktop launcher when the folder exists, no self test.

## After the first run

`wingsuit onboard` again is safe: it keeps the settings file, keeps a key
that is there, skips files whose checksums match, and asks only what is
still open.
