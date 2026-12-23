//! The directories the desktop conventions name: the home directory, the
//! data and configuration directories, and the desktop folder. Read from
//! the environment the way the freedesktop.org base directory specification
//! says, so a test can point all of it at a throwaway directory.

use std::path::{Path, PathBuf};

/// The user's home directory. None without one, which is no place to
/// install anything.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .filter(|h| h.is_absolute())
}

/// `$XDG_DATA_HOME`, by default `~/.local/share`: the applications menu
/// and the icons live under it.
pub fn data_home() -> Option<PathBuf> {
    dir("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_CONFIG_HOME`, by default `~/.config`.
pub fn config_home() -> Option<PathBuf> {
    dir("XDG_CONFIG_HOME", ".config")
}

fn dir(variable: &str, default: &str) -> Option<PathBuf> {
    match std::env::var_os(variable)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        // A relative path is ignored by the specification.
        Some(dir) if dir.is_absolute() => Some(dir),
        _ => home().map(|h| h.join(default)),
    }
}

/// The desktop folder, when it exists: what `xdg-user-dir DESKTOP` says,
/// else `~/Desktop`.
pub fn desktop_dir() -> Option<PathBuf> {
    if let Ok(out) = std::process::Command::new("xdg-user-dir")
        .arg("DESKTOP")
        .output()
        && out.status.success()
    {
        let dir = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !dir.is_empty() {
            let dir = PathBuf::from(dir);
            return dir.is_dir().then_some(dir);
        }
    }
    home().map(|h| h.join("Desktop")).filter(|d| d.is_dir())
}

/// A path for a person to read: `~/...` under the home directory, as the
/// documentation writes it.
pub fn show(path: &Path) -> String {
    match home() {
        Some(home) => match path.strip_prefix(&home) {
            Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        },
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_under_the_home_are_shown_with_a_tilde() {
        let home = home().expect("the tests need a HOME");
        assert_eq!(
            show(&home.join(".config/wingsuit/config.toml")),
            "~/.config/wingsuit/config.toml"
        );
        assert_eq!(show(&home), "~");
        assert_eq!(show(Path::new("/usr/bin")), "/usr/bin");
        assert!(data_home().is_some() && config_home().is_some());
    }
}
