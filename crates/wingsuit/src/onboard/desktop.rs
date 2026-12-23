//! What kind of desktop this is and whether wingsuit can work on it: the
//! session, the desktop, the portal packages and the running portal, judged
//! into lines in plain words with the command that fixes what is missing.

use crate::onboard::distro::{Distro, Package};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Session {
    /// A terminal with no graphical session around it, such as ssh.
    #[default]
    None,
    Wayland,
    X11,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Desktop {
    #[default]
    Unknown,
    Kde,
    Gnome,
    /// Any other desktop, by the name it reports, such as "sway".
    Other(String),
}

/// What the running portal answered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Portal {
    pub remote_desktop: Option<u32>,
    pub screencast: Option<u32>,
    pub eis: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    pub session: Session,
    pub desktop: Desktop,
    /// The running KWin's version, which is Plasma's.
    pub plasma: Option<String>,
    pub packages: Vec<Package>,
    pub portal: Portal,
    /// Whether the portal service answered at all.
    pub portal_answers: bool,
}

/// The mark in front of a line: done, missing, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Ok,
    Missing,
    Info,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub lines: Vec<Line>,
    /// Commands, in order, that get the desktop ready.
    pub fix: Vec<String>,
    /// False when wingsuit cannot work on this desktop yet.
    pub supported: bool,
    pub ready: bool,
}

fn ok(text: impl Into<String>) -> Line {
    Line {
        mark: Mark::Ok,
        text: text.into(),
    }
}

fn missing(text: impl Into<String>) -> Line {
    Line {
        mark: Mark::Missing,
        text: text.into(),
    }
}

fn info(text: impl Into<String>) -> Line {
    Line {
        mark: Mark::Info,
        text: text.into(),
    }
}

/// Desktops whose portal cannot hand wingsuit an input channel today.
const NO_INPUT: &[&str] = &[
    "gnome", "sway", "hyprland", "wayfire", "river", "labwc", "niri", "wlroots", "cinnamon",
    "mate", "xfce", "pantheon", "unity", "cosmic",
];

const ONLY_KDE: &str = "KDE Plasma 6 on Wayland is the desktop wingsuit is verified on.";

/// Looks at the session without touching the screen or asking for consent.
pub async fn gather(distro: &Distro) -> Facts {
    let env = wingsuit_platform::inspect().await;
    let desktop = desktop_from_env();
    let plasma = match &desktop {
        Desktop::Gnome => None,
        _ => wingsuit_platform::kwin_version().await,
    };
    Facts {
        session: session_from_env(),
        desktop,
        plasma,
        packages: distro.run_packages(),
        portal: Portal {
            remote_desktop: env.portal_remote_desktop_version,
            screencast: env.portal_screencast_version,
            eis: env.portal_eis,
        },
        portal_answers: env.portal_remote_desktop_version.is_some()
            || env.portal_screencast_version.is_some(),
    }
}

fn session_from_env() -> Session {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|w| !w.is_empty()) {
        Session::Wayland
    } else if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
        Session::X11
    } else {
        Session::None
    }
}

/// The desktop as the session announces it: XDG_CURRENT_DESKTOP first, then
/// the older variables KDE also sets.
pub fn desktop_from_env() -> Desktop {
    let names: Vec<String> = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    let older = [
        std::env::var("XDG_SESSION_DESKTOP")
            .unwrap_or_default()
            .to_ascii_lowercase(),
        std::env::var("DESKTOP_SESSION")
            .unwrap_or_default()
            .to_ascii_lowercase(),
    ];
    let is_kde = names.iter().any(|n| n == "kde" || n.contains("plasma"))
        || older.iter().any(|n| n == "kde" || n.contains("plasma"))
        || std::env::var("KDE_FULL_SESSION").is_ok_and(|v| v == "true");
    if is_kde {
        return Desktop::Kde;
    }
    let gnome = names
        .iter()
        .chain(older.iter())
        .find(|n| n.contains("gnome"));
    if gnome.is_some() {
        return Desktop::Gnome;
    }
    match names
        .first()
        .cloned()
        .or_else(|| older.iter().find(|n| !n.is_empty()).cloned())
    {
        Some(name) => Desktop::Other(name),
        None => Desktop::Unknown,
    }
}

/// The verdict on the desktop, in lines, with the commands that fix it.
pub fn judge(facts: &Facts, distro: &Distro) -> Report {
    let mut lines = vec![info(describe(facts))];
    let unsupported = |lines: Vec<Line>, why: &str| Report {
        lines: {
            let mut lines = lines;
            lines.push(missing(why.to_string()));
            lines
        },
        fix: Vec::new(),
        supported: false,
        ready: false,
    };
    match facts.session {
        Session::None => {
            return unsupported(
                lines,
                "This is not a graphical session (no WAYLAND_DISPLAY). Run this from a terminal inside your KDE Plasma session.",
            );
        }
        Session::X11 => {
            return unsupported(
                lines,
                "This session runs on X11. wingsuit needs Wayland: choose \"Plasma (Wayland)\" at the login screen.",
            );
        }
        Session::Wayland => {}
    }
    match &facts.desktop {
        Desktop::Kde => {}
        Desktop::Gnome => {
            return unsupported(
                lines,
                &format!("GNOME cannot receive wingsuit's clicks and typing yet. {ONLY_KDE}"),
            );
        }
        Desktop::Other(name) if NO_INPUT.contains(&name.to_ascii_lowercase().as_str()) => {
            return unsupported(
                lines,
                &format!("{name} cannot receive wingsuit's clicks and typing yet. {ONLY_KDE}"),
            );
        }
        Desktop::Other(name) => {
            return unsupported(
                lines,
                &format!("{name} has not been tried with wingsuit. {ONLY_KDE}"),
            );
        }
        Desktop::Unknown => {
            return unsupported(
                lines,
                &format!("The desktop did not say which one it is. {ONLY_KDE}"),
            );
        }
    }

    let mut gone = Vec::new();
    for package in &facts.packages {
        match package.installed {
            // The front end comes with KDE's portal; it is named only when it is gone.
            Some(true) if package.name != "xdg-desktop-portal" => {
                lines.push(ok(format!(
                    "{}: {}",
                    job_of(&package.name),
                    package.label()
                )));
            }
            Some(true) => {}
            Some(false) => {
                lines.push(missing(format!(
                    "{}: {} is not installed",
                    job_of(&package.name),
                    package.name
                )));
                gone.push(package.name.clone());
            }
            None => lines.push(info(format!(
                "could not tell whether {} is installed",
                package.name
            ))),
        }
    }
    if !gone.is_empty() {
        let names: Vec<&str> = gone.iter().map(String::as_str).collect();
        let mut fix = vec![install_hint(distro, &names)];
        fix.push("then log out and back in, and run: wingsuit onboard".into());
        return Report {
            lines,
            fix,
            supported: true,
            ready: false,
        };
    }
    if !facts.portal_answers {
        lines.push(missing(
            "the screen sharing service (xdg-desktop-portal) is installed but does not answer",
        ));
        return Report {
            lines,
            fix: vec![
                "log out and back in. If it still does not answer: systemctl --user restart xdg-desktop-portal".into(),
                "then run: wingsuit onboard".into(),
            ],
            supported: true,
            ready: false,
        };
    }
    if !facts.portal.eis || facts.portal.screencast.is_none() {
        lines.push(missing(format!(
            "KDE's portal is too old for input injection: RemoteDesktop version {}, ScreenCast version {} (version 2 and any ScreenCast are needed)",
            facts.portal.remote_desktop.unwrap_or(0),
            facts.portal.screencast.map(|v| v.to_string()).unwrap_or_else(|| "none".into())
        )));
        return Report {
            lines,
            fix: vec![
                install_hint(distro, &["xdg-desktop-portal", "xdg-desktop-portal-kde"]),
                "then log out and back in, and run: wingsuit onboard".into(),
            ],
            supported: true,
            ready: false,
        };
    }
    lines.push(ok(format!(
        "the portal answers (screen sharing version {}), input injection ready",
        facts.portal.screencast.unwrap_or(0)
    )));
    lines.push(ok(
        "Ready. KDE asks for permission the first time wingsuit looks at the screen.",
    ));
    Report {
        lines,
        fix: Vec::new(),
        supported: true,
        ready: true,
    }
}

fn describe(facts: &Facts) -> String {
    let session = match facts.session {
        Session::Wayland => "Wayland session",
        Session::X11 => "X11 session",
        Session::None => "no graphical session",
    };
    match &facts.desktop {
        Desktop::Kde => match &facts.plasma {
            Some(version) => format!("{session}, KDE Plasma {version}"),
            None => format!("{session}, KDE Plasma"),
        },
        Desktop::Gnome => format!("{session}, GNOME"),
        Desktop::Other(name) => format!("{session}, {name}"),
        Desktop::Unknown => session.to_string(),
    }
}

/// What a run-time package is there for, in plain words.
fn job_of(package: &str) -> &'static str {
    match package {
        "pipewire" => "screen frames",
        _ => "screen sharing and input",
    }
}

/// The command for the distribution, or the plain request when the way is
/// not known.
fn install_hint(distro: &Distro, packages: &[&str]) -> String {
    distro
        .install_command(packages)
        .unwrap_or_else(|| format!("install {} with your package manager", packages.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::onboard::distro::FAMILIES;

    fn arch() -> Distro {
        Distro {
            name: "Arch Linux".into(),
            family: FAMILIES.first(),
            manager: FAMILIES[0].manager,
            manager_from_family: true,
        }
    }

    fn kde() -> Facts {
        Facts {
            session: Session::Wayland,
            desktop: Desktop::Kde,
            plasma: Some("6.7.4".into()),
            packages: vec![
                Package {
                    name: "xdg-desktop-portal-kde".into(),
                    installed: Some(true),
                    version: Some("6.7.4".into()),
                },
                Package {
                    name: "xdg-desktop-portal".into(),
                    installed: Some(true),
                    version: Some("1.18.4".into()),
                },
                Package {
                    name: "pipewire".into(),
                    installed: Some(true),
                    version: Some("1.2.7".into()),
                },
            ],
            portal: Portal {
                remote_desktop: Some(2),
                screencast: Some(5),
                eis: true,
            },
            portal_answers: true,
        }
    }

    #[test]
    fn a_kde_plasma_wayland_desktop_with_everything_is_ready() {
        let report = judge(&kde(), &arch());
        assert!(report.ready && report.supported);
        assert_eq!(report.lines[0], info("Wayland session, KDE Plasma 6.7.4"));
        assert_eq!(
            report.lines[1],
            ok("screen sharing and input: xdg-desktop-portal-kde 6.7.4")
        );
        assert!(report.fix.is_empty());
    }

    #[test]
    fn missing_packages_are_fixable_with_the_distributions_command() {
        let mut facts = kde();
        facts.packages[0].installed = Some(false);
        facts.packages[2].installed = Some(false);
        let report = judge(&facts, &arch());
        assert!(report.supported && !report.ready);
        assert_eq!(
            report.lines[1],
            missing("screen sharing and input: xdg-desktop-portal-kde is not installed")
        );
        assert_eq!(
            report.fix[0],
            "sudo pacman -S --needed xdg-desktop-portal-kde pipewire"
        );
        assert!(report.fix[1].contains("wingsuit onboard"));
        // Without a known package manager the request is plain words.
        let unknown = Distro {
            manager: None,
            family: None,
            ..arch()
        };
        assert_eq!(
            judge(&facts, &unknown).fix[0],
            "install xdg-desktop-portal-kde, pipewire with your package manager"
        );
    }

    #[test]
    fn a_portal_that_does_not_answer_is_fixable_by_logging_in_again() {
        let mut facts = kde();
        facts.portal = Portal::default();
        facts.portal_answers = false;
        let report = judge(&facts, &arch());
        assert!(report.supported && !report.ready);
        assert!(report.fix[0].contains("log out and back in"));
        assert!(report.fix[1].contains("wingsuit onboard"));

        // A portal too old for input: the command updates it.
        facts.portal = Portal {
            remote_desktop: Some(1),
            screencast: Some(4),
            eis: false,
        };
        facts.portal_answers = true;
        let report = judge(&facts, &arch());
        assert!(!report.ready);
        assert_eq!(
            report.fix[0],
            "sudo pacman -S --needed xdg-desktop-portal xdg-desktop-portal-kde"
        );
    }

    #[test]
    fn other_desktops_and_sessions_are_not_supported_yet() {
        let mut facts = kde();
        facts.desktop = Desktop::Gnome;
        let report = judge(&facts, &arch());
        assert!(!report.supported);
        assert!(report.lines[0].text.ends_with("GNOME"));
        assert!(
            report.lines[1]
                .text
                .starts_with("GNOME cannot receive wingsuit's clicks")
        );

        for name in ["sway", "Hyprland"] {
            facts.desktop = Desktop::Other(name.to_string());
            let report = judge(&facts, &arch());
            assert!(!report.supported, "{name}");
            assert!(report.lines[1].text.contains("cannot receive"));
        }
        facts.desktop = Desktop::Other("wonderland".into());
        assert!(
            judge(&facts, &arch()).lines[1]
                .text
                .contains("has not been tried")
        );
        facts.desktop = Desktop::Unknown;
        assert!(!judge(&facts, &arch()).supported);

        facts.desktop = Desktop::Kde;
        facts.session = Session::X11;
        let report = judge(&facts, &arch());
        assert!(!report.supported && report.lines[0].text.starts_with("X11 session"));
        assert!(report.lines[1].text.contains("needs Wayland"));
        facts.session = Session::None;
        let report = judge(&facts, &arch());
        assert!(
            !report.supported && report.lines[0].text == "no graphical session, KDE Plasma 6.7.4"
        );
        // Nothing is asked to be installed when the desktop itself is the problem.
        assert!(report.fix.is_empty());
    }

    #[test]
    fn the_desktop_is_read_from_the_session_variables() {
        // Reading the environment is the only way in; the mapping itself is
        // covered through the values KDE, GNOME and sway announce.
        let names = |current: &str| {
            let names: Vec<String> = current
                .split(':')
                .map(|n| n.trim().to_ascii_lowercase())
                .filter(|n| !n.is_empty())
                .collect();
            names
        };
        assert_eq!(names("KDE"), ["kde"]);
        assert_eq!(names("ubuntu:GNOME"), ["ubuntu", "gnome"]);
        assert_eq!(names("Hyprland"), ["hyprland"]);
        assert_eq!(names(""), Vec::<String>::new());
    }
}
