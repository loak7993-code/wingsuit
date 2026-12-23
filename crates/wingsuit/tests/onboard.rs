//! The wizard, run for real in a throwaway home: nothing here reaches
//! the user's files, the network or the desktop.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_wingsuit");
const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/os-release.d");

/// A throwaway home on a KDE Plasma Wayland session, with stand-ins for the
/// programs the wizard asks.
struct Home {
    dir: PathBuf,
}

impl Home {
    fn new() -> Self {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("wingsuit-onboard-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let home = Home { dir };
        for sub in [
            "bin",
            "run",
            "Desktop",
            ".config",
            ".local/share",
            ".cache",
            ".local/state",
        ] {
            std::fs::create_dir_all(home.dir.join(sub)).unwrap();
        }
        home.stand_in(
            "pacman",
            r#"[ "$1" = "-Q" ] || exit 2
case " $FAKE_PACMAN_MISSING " in *" $2 "*) echo "error: package '$2' was not found" >&2; exit 1 ;; esac
case "$2" in *portal-kde) echo "$2 6.7.4" ;; pipewire) echo "$2 1.2.7" ;; *) echo "$2 1.18.4" ;; esac"#,
        );
        home
    }

    fn stand_in(&self, name: &str, script: &str) {
        let file = self.dir.join("bin").join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// The wizard with nothing of this machine around it: no session bus, no
    /// real session, only the stand-ins and the system's own basic tools.
    fn command(&self) -> Command {
        let mut command = Command::new(BIN);
        let path = std::env::join_paths([
            self.dir.join("bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ])
        .unwrap();
        command
            .arg("onboard")
            .env_clear()
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join(".config"))
            .env("XDG_DATA_HOME", self.dir.join(".local/share"))
            .env("XDG_CACHE_HOME", self.dir.join(".cache"))
            .env("XDG_STATE_HOME", self.dir.join(".local/state"))
            .env("XDG_RUNTIME_DIR", self.dir.join("run"))
            .env("PATH", path)
            .env("WINGSUIT_OS_RELEASE", Path::new(FIXTURES).join("arch"))
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_CURRENT_DESKTOP", "KDE")
            .env("XDG_SESSION_DESKTOP", "KDE")
            .env("WAYLAND_DISPLAY", "wayland-0")
            .env("LANG", "C")
            .env("TERM", "dumb");
        command
    }

    fn path(&self, rest: &str) -> PathBuf {
        self.dir.join(rest)
    }

    fn read(&self, rest: &str) -> String {
        std::fs::read_to_string(self.path(rest)).unwrap_or_default()
    }

    /// Every file under the home, with its mode, so two runs can be compared.
    fn snapshot(&self) -> Vec<String> {
        let mut files = Vec::new();
        let mut stack = vec![self.dir.clone()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let mode = entry.metadata().unwrap().permissions().mode() & 0o777;
                    files.push(format!(
                        "{} {mode:o} {}",
                        path.strip_prefix(&self.dir).unwrap().display(),
                        std::fs::read(&path).map(|b| sha(&b)).unwrap_or_default()
                    ));
                }
            }
        }
        files.sort();
        files
    }
}

/// A short fingerprint of a file's content, enough to see a change.
fn sha(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

struct Output {
    status: i32,
    stdout: String,
    stderr: String,
}

fn run(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    Output {
        status: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

#[test]
fn yes_takes_every_default_and_fits_on_two_screens() {
    let home = Home::new();
    let out = run(&mut home.command().arg("--yes"));
    eprintln!("{}\n{}", out.stdout, out.stderr);
    assert_eq!(out.status, 0, "{}", out.stderr);
    let config = home.read(".config/wingsuit/config.toml");
    assert!(config.contains("model = \"glm-5.3-flash\""), "{config}");
    assert!(config.contains("base_url = \"https://api.z.ai/api/coding/paas/v4\""));
    assert!(config.contains("[provider.extra_body.thinking]"));
    assert!(
        config.contains("# A vision model. Examples:"),
        "the comments stay"
    );
    assert!(
        !home.path(".config/wingsuit/api_key").exists(),
        "no key was typed"
    );
    let entry = home.read(".local/share/applications/wingsuit-chat.desktop");
    assert!(entry.contains("Exec=wingsuit chat"), "{entry}");
    assert!(
        home.path(".local/share/icons/hicolor/256x256/apps/wingsuit.png")
            .is_file()
    );
    assert!(
        home.path("Desktop/wingsuit-chat.desktop").is_file(),
        "the desktop folder exists, so a launcher goes there"
    );
    assert!(
        !home
            .path(".config/autostart/wingsuit-chat.desktop")
            .exists()
    );
    assert!(!out.stdout.contains('\x1b'), "no colour without a terminal");
    assert!(
        out.stdout.contains("[--] the screen sharing service"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("Fix it, then run: wingsuit onboard")
            || out.stdout.contains("wingsuit onboard")
    );
    let lines = out.stdout.lines().count();
    eprintln!("the wizard printed {lines} lines");
    assert!(lines <= 48, "{lines} lines");
    for line in out.stdout.lines() {
        assert!(line.chars().count() <= 80, "{}", line);
    }
}

#[test]
fn a_second_run_changes_nothing() {
    let home = Home::new();
    assert_eq!(run(&mut home.command().arg("--yes")).status, 0);
    let before = home.snapshot();
    assert_eq!(run(&mut home.command().arg("--yes")).status, 0);
    assert_eq!(home.snapshot(), before);
}

#[test]
fn a_key_typed_blind_is_kept_private_and_never_printed() {
    let home = Home::new();
    let key = "sk-test-secret-0123456789abcdef";
    let mut command = home.command();
    command.stdin(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    // An endpoint of the user's own on this machine, so that the check of the
    // key stays on this machine too.
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(format!("7\nhttp://127.0.0.1:9/v1\nm\n{key}\n").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    eprintln!("{stdout}\n{stderr}");
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let key_file = home.path(".config/wingsuit/api_key");
    assert_eq!(
        std::fs::read_to_string(&key_file).unwrap(),
        format!("{key}\n")
    );
    assert_eq!(
        std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let config = home.read(".config/wingsuit/config.toml");
    assert!(
        config.contains("api_key_cmd = [\"cat\", \"~/.config/wingsuit/api_key\"]"),
        "{config}"
    );
    assert!(config.contains("base_url = \"http://127.0.0.1:9/v1\""));
    assert!(!stdout.contains(key), "the key was printed");
    assert!(!stderr.contains(key), "the key was printed");
    assert!(
        stdout.contains("Saved the key in ~/.config/wingsuit/api_key"),
        "{stdout}"
    );
    assert!(stdout.contains("the model did not answer"), "{stdout}");
}

#[test]
fn a_desktop_that_cannot_receive_input_stops_the_wizard_before_anything_is_written() {
    for (desktop, expected) in [
        ("GNOME", "GNOME cannot receive"),
        ("sway", "cannot receive"),
    ] {
        let home = Home::new();
        let before = home.snapshot();
        let out = run(&mut home
            .command()
            .arg("--yes")
            .env("XDG_CURRENT_DESKTOP", desktop));
        eprintln!("{}\n{}", out.stdout, out.stderr);
        assert_eq!(out.status, 3, "{}", out.stderr);
        assert!(out.stdout.contains(expected), "{}", out.stdout);
        assert!(out.stdout.contains("Stopped. Nothing was changed."));
        assert_eq!(home.snapshot(), before, "{desktop}");
    }
}

#[test]
fn without_a_graphical_session_it_stops_too() {
    let home = Home::new();
    let before = home.snapshot();
    let out = run(&mut home
        .command()
        .arg("--yes")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_SESSION_TYPE")
        .env_remove("XDG_CURRENT_DESKTOP"));
    assert_eq!(out.status, 3);
    assert!(out.stdout.contains("not a graphical session"));
    assert_eq!(home.snapshot(), before);
}

#[test]
fn what_is_missing_comes_with_the_command_for_the_distribution() {
    let home = Home::new();
    let out = run(&mut home
        .command()
        .arg("--yes")
        .env("FAKE_PACMAN_MISSING", "pipewire"));
    eprintln!("{}", out.stdout);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(
        out.stdout
            .contains("screen frames: pipewire is not installed"),
        "{}",
        out.stdout
    );
    assert!(
        out.stdout.contains("> sudo pacman -S --needed pipewire"),
        "{}",
        out.stdout
    );
    assert!(out.stdout.contains("log out and back in"));
}

#[test]
fn the_flags_answer_the_questions_the_wizard_would_ask() {
    let home = Home::new();
    let out = run(&mut home
        .command()
        .args(["--yes", "--no-desktop-shortcut", "--autostart"]));
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(!home.path("Desktop/wingsuit-chat.desktop").exists());
    assert!(
        home.path(".config/autostart/wingsuit-chat.desktop")
            .is_file()
    );
    let autostart = home.read(".config/autostart/wingsuit-chat.desktop");
    assert!(autostart.contains("Exec="));
    assert!(autostart.contains(" chat"));
}

#[test]
fn the_wizard_survives_a_broken_settings_file() {
    let home = Home::new();
    std::fs::create_dir_all(home.path(".config/wingsuit")).unwrap();
    std::fs::write(
        home.path(".config/wingsuit/config.toml"),
        "[provider]\nmodle = \"x\"\n",
    )
    .unwrap();
    let out = run(&mut home.command().arg("--yes"));
    eprintln!("{}\n{}", out.stdout, out.stderr);
    assert_eq!(out.status, 0, "{}", out.stderr);
    assert!(
        out.stdout.contains("the model is not set up"),
        "{}",
        out.stdout
    );
    assert_eq!(
        home.read(".config/wingsuit/config.toml"),
        "[provider]\nmodle = \"x\"\n",
        "a file the user wrote is never overwritten"
    );
    assert!(
        home.path(".local/share/applications/wingsuit-chat.desktop")
            .is_file()
    );
}

#[test]
fn every_line_the_wizard_prints_stays_within_the_width() {
    let home = Home::new();
    let out = run(&mut home.command().args(["--yes", "--autostart"]));
    for line in out.stdout.lines() {
        assert!(line.chars().count() <= 80, "{}", line);
    }
    let _ = Path::new(FIXTURES);
}
