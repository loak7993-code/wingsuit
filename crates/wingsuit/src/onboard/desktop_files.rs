//! The files that put wingsuit into the desktop: the applications menu
//! entry with its icon, a launcher on the desktop folder, and an entry that
//! starts wingsuit at login. The installer writes the same files from the
//! same templates.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The launcher entry, as packaged. Its Exec line names the command for a
/// shell; the file that is installed names the binary in full, because
/// launchers do not inherit the shell's PATH.
const ENTRY: &str = include_str!("../../../../packaging/wingsuit-chat.desktop");

type Icon = (u32, &'static [u8]);
const ICONS: [Icon; 3] = [
    (128, include_bytes!("../../../../assets/icon-128.png")),
    (256, include_bytes!("../../../../assets/icon-256.png")),
    (512, include_bytes!("../../../../assets/icon-512.png")),
];

/// What to write, beyond the menu entry and the icon, which always go in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wants {
    pub desktop_shortcut: bool,
    pub autostart: bool,
}

/// What was written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Written {
    pub menu_entry: Option<PathBuf>,
    pub icons: Vec<PathBuf>,
    pub desktop_shortcut: Option<PathBuf>,
    pub autostart: Option<PathBuf>,
}

/// The name of the entry, without the directory.
pub const ENTRY_NAME: &str = "wingsuit-chat.desktop";

/// The menu entry for a binary at this path.
pub fn menu_entry(wingsuit: &Path) -> String {
    ENTRY.replace(
        "Exec=wingsuit chat",
        &format!("Exec={} chat", exec_word(wingsuit)),
    )
}

/// The entry that starts the chat window at login.
pub fn autostart_entry(wingsuit: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=wingsuit\nComment=Start the wingsuit chat window when you log in\nExec={} chat\nIcon=wingsuit\nTerminal=false\nStartupWMClass=wingsuit-chat\nX-GNOME-Autostart-enabled=true\n",
        exec_word(wingsuit)
    )
}

/// A path as a Desktop Entry's Exec line writes it: quoted when it holds a
/// character the format reserves.
fn exec_word(wingsuit: &Path) -> String {
    let text = wingsuit.display().to_string();
    if text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
    {
        text
    } else {
        format!("\"{}\"", text.replace(['\\', '"', '`'], "\\$0"))
    }
}

/// The directories the desktop looks in for the files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Places {
    /// `$XDG_DATA_HOME`: the menu entry and the icons go under it.
    pub data: PathBuf,
    /// `$XDG_CONFIG_HOME`: the autostart entry goes under it.
    pub config: PathBuf,
    /// The desktop folder, when it exists.
    pub desktop: Option<PathBuf>,
}

/// Writes the entries and icons, removes what was asked for before and is
/// not wanted now, and returns what is on disk. Each file is written only
/// when its content differs, so a second run leaves the desktop as it is.
pub fn install(wingsuit: &Path, places: &Places, wants: &Wants) -> std::io::Result<Written> {
    let mut written = Written::default();
    let entry = places.data.join("applications").join(ENTRY_NAME);
    write_if_changed(&entry, menu_entry(wingsuit).as_bytes(), 0o644)?;
    written.menu_entry = Some(entry);
    // The cache of entries: rebuilt when the tool is there, harmless without.
    let _ = Command::new("update-desktop-database")
        .arg(places.data.join("applications"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    for (size, png) in ICONS {
        let icon = places
            .data
            .join("icons/hicolor")
            .join(format!("{size}x{size}/apps/wingsuit.png"));
        write_if_changed(&icon, png, 0o644)?;
        written.icons.push(icon);
    }
    let autostart = places.config.join("autostart").join(ENTRY_NAME);
    if wants.autostart {
        write_if_changed(&autostart, autostart_entry(wingsuit).as_bytes(), 0o644)?;
        written.autostart = Some(autostart);
    } else {
        remove_if_there(&autostart)?;
    }
    let desktop = places.desktop.as_ref().map(|dir| dir.join(ENTRY_NAME));
    match (wants.desktop_shortcut, &desktop) {
        (true, Some(path)) => {
            // Executable, and trusted for GNOME and Plasma: both ask before
            // they run a launcher from the desktop unless it is marked.
            write_if_changed(path, menu_entry(wingsuit).as_bytes(), 0o755)?;
            let _ = Command::new("gio")
                .args(["set", "metadata::trusted", "true"])
                .arg(path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            written.desktop_shortcut = Some(path.clone());
        }
        (_, Some(path)) => remove_if_there(path)?,
        (_, None) => {}
    }
    Ok(written)
}

fn write_if_changed(path: &Path, content: &[u8], mode: u32) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == content)
        && std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o777 == mode)
    {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

fn remove_if_there(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(root: &Path) -> Places {
        Places {
            data: root.join(".local/share"),
            config: root.join(".config"),
            desktop: Some(root.join("Desktop")),
        }
    }

    #[test]
    fn the_entries_name_the_binary_in_full() {
        let entry = menu_entry(Path::new("/home/u/.local/bin/wingsuit"));
        assert!(entry.contains("Exec=/home/u/.local/bin/wingsuit chat\n"));
        assert!(entry.contains("Icon=wingsuit"));
        assert!(entry.contains("StartupWMClass=wingsuit-chat"));
        // A path with a space is quoted, as the format wants.
        let spaced = menu_entry(Path::new("/home/a b/bin/wingsuit"));
        assert!(spaced.contains("Exec=\"/home/a b/bin/wingsuit\" chat"));
        let auto = autostart_entry(Path::new("/opt/wingsuit"));
        assert!(auto.contains("Exec=/opt/wingsuit chat"));
        assert!(auto.contains("X-GNOME-Autostart-enabled=true"));
        assert!(auto.ends_with('\n'));
    }

    #[test]
    fn the_files_go_where_the_desktop_looks_and_only_when_they_change() {
        let root = tempfile::tempdir().unwrap();
        let places = places(root.path());
        std::fs::create_dir_all(root.path().join("Desktop")).unwrap();
        let wingsuit = Path::new("/home/u/.local/bin/wingsuit");
        let written = install(wingsuit, &places, &Wants::default()).unwrap();
        let entry = root
            .path()
            .join(".local/share/applications/wingsuit-chat.desktop");
        assert_eq!(written.menu_entry.as_deref(), Some(entry.as_path()));
        assert_eq!(
            std::fs::read_to_string(&entry).unwrap(),
            menu_entry(wingsuit)
        );
        let icon = root
            .path()
            .join(".local/share/icons/hicolor/256x256/apps/wingsuit.png");
        assert_eq!(
            std::fs::read(&icon).unwrap(),
            include_bytes!("../../../../assets/icon-256.png")
        );
        assert_eq!(written.icons.len(), 3);
        // Off by default: nothing on the desktop, no autostart.
        assert!(!root.path().join("Desktop/wingsuit-chat.desktop").exists());
        assert!(
            !root
                .path()
                .join(".config/autostart/wingsuit-chat.desktop")
                .exists()
        );

        // Written files keep their time when nothing changed.
        let before = std::fs::metadata(&entry).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let _ = install(wingsuit, &places, &Wants::default()).unwrap();
        assert_eq!(
            std::fs::metadata(&entry).unwrap().modified().unwrap(),
            before
        );

        let wants = Wants {
            desktop_shortcut: true,
            autostart: true,
        };
        let written = install(wingsuit, &places, &wants).unwrap();
        let desktop = root.path().join("Desktop/wingsuit-chat.desktop");
        assert_eq!(written.desktop_shortcut.as_deref(), Some(desktop.as_path()));
        assert_eq!(
            std::fs::metadata(&desktop).unwrap().permissions().mode() & 0o777,
            0o755,
            "KDE and GNOME run a desktop launcher only when it is executable"
        );
        assert!(
            root.path()
                .join(".config/autostart/wingsuit-chat.desktop")
                .exists()
        );

        // A later run without the extras takes them away again.
        let written = install(wingsuit, &places, &Wants::default()).unwrap();
        assert!(written.desktop_shortcut.is_none() && written.autostart.is_none());
        assert!(!desktop.exists());
        assert!(
            !root
                .path()
                .join(".config/autostart/wingsuit-chat.desktop")
                .exists()
        );
        assert!(entry.exists(), "the menu entry stays");

        // Without a desktop folder the question does not come up.
        let bare = Places {
            desktop: None,
            ..places.clone()
        };
        let written = install(wingsuit, &bare, &wants).unwrap();
        assert!(written.desktop_shortcut.is_none());
        assert!(written.autostart.is_some());
    }
}
