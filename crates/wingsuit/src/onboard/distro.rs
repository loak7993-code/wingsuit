//! Which distribution this is, how to ask its package manager what is
//! installed, and the command that installs what is missing. The installer
//! (packaging/install.sh) carries the same table for the build dependencies,
//! and a test here reads its lines and holds the two together.

use std::path::PathBuf;
use std::process::Command;

/// The package managers the hints know how to speak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Manager {
    Pacman,
    Apt,
    Dnf,
    Zypper,
    Apk,
    Xbps,
    Nix,
    Portage,
}

impl Manager {
    /// The command that asks whether a package is installed, and what it
    /// answers when it is. None where there is nothing to ask: NixOS has no
    /// global packages and Gentoo's query needs the category.
    fn query(self) -> Option<Query> {
        match self {
            Manager::Pacman => Some(Query {
                program: "pacman",
                args: &["-Q"],
                installed: |out| out.status.success(),
                version: |out, _| first_field(&out.stdout, 1),
            }),
            Manager::Apt => Some(Query {
                program: "dpkg-query",
                args: &["-W", "-f=${Status} ${Version}"],
                installed: |out| {
                    out.status.success()
                        && String::from_utf8_lossy(&out.stdout).contains("install ok installed")
                },
                version: |out, _| first_field(&out.stdout, 2),
            }),
            Manager::Dnf | Manager::Zypper => Some(Query {
                program: "rpm",
                args: &["-q"],
                installed: |out| out.status.success(),
                // "name-6.3.4-1.fc41.x86_64": the version follows the name, hyphens
                // in the name included, and ends at the release.
                version: |out, package| {
                    first_field(&out.stdout, 0).and_then(|s| {
                        s.strip_prefix(package)?
                            .strip_prefix('-')?
                            .split('-')
                            .next()
                            .map(str::to_string)
                    })
                },
            }),
            Manager::Apk => Some(Query {
                program: "apk",
                args: &["info", "-e"],
                installed: |out| out.status.success(),
                version: |_, _| None,
            }),
            Manager::Xbps => Some(Query {
                program: "xbps-query",
                args: &["-I"],
                installed: |out| out.status.success(),
                version: |out, _| {
                    String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .find_map(|l| l.strip_prefix("pkgver: "))
                        .map(|v| v.split('_').next().unwrap_or(v).to_string())
                },
            }),
            Manager::Nix | Manager::Portage => None,
        }
    }

    /// The command a person runs to install these packages. With sudo where
    /// the distribution needs it: the wizard prints it and never runs it.
    pub fn install(self, packages: &[&str]) -> String {
        let list = packages.join(" ");
        match self {
            Manager::Pacman => format!("sudo pacman -S --needed {list}"),
            Manager::Apt => format!("sudo apt install {list}"),
            Manager::Dnf => format!("sudo dnf install {list}"),
            Manager::Zypper => format!("sudo zypper install {list}"),
            Manager::Apk => format!("sudo apk add {list}"),
            Manager::Xbps => format!("sudo xbps-install -S {list}"),
            // A shell with the packages in it, no root required.
            Manager::Nix => format!("nix-shell -p {list}"),
            Manager::Portage => format!("sudo emerge --ask {list}"),
        }
    }
}

struct Query {
    program: &'static str,
    args: &'static [&'static str],
    installed: fn(&std::process::Output) -> bool,
    version: fn(&std::process::Output, package: &str) -> Option<String>,
}

/// The second word of the first line, when there is one.
fn first_field(stdout: &[u8], index: usize) -> Option<String> {
    String::from_utf8_lossy(stdout)
        .lines()
        .next()?
        .split_whitespace()
        .nth(index)
        .map(str::to_string)
}

/// A package and what is known about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    /// None when nothing could tell.
    pub installed: Option<bool>,
    pub version: Option<String>,
}

impl Package {
    /// "xdg-desktop-portal-kde 6.7.4", or the name alone.
    pub fn label(&self) -> String {
        match &self.version {
            Some(v) => format!("{} {v}", self.name),
            None => self.name.clone(),
        }
    }
}

/// What wingsuit needs on a KDE Plasma desktop: the portal front end, KDE's
/// backend for it (screen sharing and input) and PipeWire (the frames).
const RUN_PACKAGES: &[&str] = &["xdg-desktop-portal-kde", "xdg-desktop-portal", "pipewire"];

/// Everything that is known per distribution family. In the same order as
/// the installer's table.
pub const FAMILIES: &[Family] = &[
    Family {
        ids: &[
            "arch",
            "manjaro",
            "endeavouros",
            "endeavour-arch",
            "endeavour",
            "garuda",
            "cachyos",
            "artix",
            "steamos",
            "arcolinux",
            "biglinux",
        ],
        name: "Arch Linux and its derivatives",
        manager: Some(Manager::Pacman),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "base-devel",
            "rust",
            "pkgconf",
            "wayland",
            "pipewire",
            "libxkbcommon",
            "vulkan-icd-loader",
            "mesa-vulkan-drivers",
        ],
        llama_package: None,
    },
    Family {
        ids: &[
            "debian",
            "ubuntu",
            "linuxmint",
            "pop",
            "kali",
            "zorin",
            "elementary",
            "neon",
            "deepin",
            "pureos",
            "tuxedo",
        ],
        name: "Debian, Ubuntu and their derivatives",
        manager: Some(Manager::Apt),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "build-essential",
            "pkg-config",
            "libpipewire-0.3-dev",
            "libwayland-dev",
            "wayland-protocols",
            "libxkbcommon-dev",
            "libvulkan1",
            "mesa-vulkan-drivers",
        ],
        llama_package: None,
    },
    Family {
        ids: &[
            "fedora",
            "rhel",
            "centos",
            "almalinux",
            "rocky",
            "ol",
            "amzn",
            "nobara",
            "bazzite",
            "eln",
        ],
        name: "Fedora and Red Hat Enterprise Linux derivatives",
        manager: Some(Manager::Dnf),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "gcc",
            "pkgconf-pkg-config",
            "pipewire-devel",
            "wayland-devel",
            "libxkbcommon-devel",
            "vulkan-loader",
            "mesa-vulkan-drivers",
        ],
        llama_package: None,
    },
    Family {
        ids: &[
            "opensuse",
            "opensuse-leap",
            "opensuse-tumbleweed",
            "sles",
            "sled",
            "suse",
        ],
        name: "openSUSE",
        manager: Some(Manager::Zypper),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "gcc",
            "pkg-config",
            "pipewire-devel",
            "wayland-devel",
            "libxkbcommon-devel",
            "vulkan-loader",
            "Mesa-vulkan-drivers",
        ],
        llama_package: None,
    },
    Family {
        ids: &["alpine", "postmarketos"],
        name: "Alpine Linux",
        manager: Some(Manager::Apk),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "build-base",
            "rust",
            "pkgconf",
            "pipewire-dev",
            "wayland-dev",
            "libxkbcommon-dev",
            "vulkan-loader",
            "mesa-vulkan-drivers",
        ],
        llama_package: Some("llama-server"),
    },
    Family {
        ids: &["void"],
        name: "Void Linux",
        manager: Some(Manager::Xbps),
        run_packages: RUN_PACKAGES,
        build_packages: &[
            "base-devel",
            "rust",
            "pkg-config",
            "pipewire-devel",
            "wayland-devel",
            "libxkbcommon-devel",
            "Vulkan-Loader",
            "mesa-vulkan-drivers",
        ],
        llama_package: None,
    },
    Family {
        ids: &["nixos"],
        name: "NixOS",
        manager: Some(Manager::Nix),
        run_packages: RUN_PACKAGES,
        // A hint only: nothing is installed system-wide without the NixOS configuration.
        build_packages: &[
            "rustc",
            "cargo",
            "pkg-config",
            "wayland",
            "libxkbcommon",
            "pipewire",
            "vulkan-loader",
            "vulkan-headers",
        ],
        llama_package: Some("llama-cpp"),
    },
    Family {
        ids: &["gentoo", "funtoo"],
        name: "Gentoo",
        manager: Some(Manager::Portage),
        run_packages: &[
            "kde-plasma/xdg-desktop-portal-kde",
            "sys-apps/xdg-desktop-portal",
            "media-video/pipewire",
        ],
        // A hint only.
        build_packages: &[
            "dev-lang/rust",
            "virtual/pkg-config",
            "media-video/pipewire",
            "dev-libs/wayland",
            "x11-libs/libxkbcommon",
            "media-libs/vulkan-loader",
        ],
        llama_package: None,
    },
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Family {
    /// The `ID`, and the `ID_LIKE` values, that select the family.
    pub ids: &'static [&'static str],
    pub name: &'static str,
    pub manager: Option<Manager>,
    /// What wingsuit needs at run time.
    pub run_packages: &'static [&'static str],
    /// What building wingsuit from source needs besides a C compiler and
    /// the packages named, for a Rust toolchain of 1.88 or newer.
    pub build_packages: &'static [&'static str],
    /// The distribution's own package for llama.cpp's server, when it has one.
    pub llama_package: Option<&'static str>,
}

/// The fields of /etc/os-release that decide anything.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsRelease {
    pub id: String,
    pub name: String,
    pub pretty: String,
    pub like: Vec<String>,
}

pub fn parse_os_release(text: &str) -> OsRelease {
    let mut os = OsRelease::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "ID" => os.id = value.to_ascii_lowercase(),
            "NAME" => os.name = value.to_string(),
            "PRETTY_NAME" => os.pretty = value.to_string(),
            "ID_LIKE" => {
                os.like = value
                    .split_whitespace()
                    .map(|t| t.to_ascii_lowercase())
                    .collect()
            }
            _ => {}
        }
    }
    if os.pretty.is_empty() {
        os.pretty = os.name.clone();
    }
    os
}

/// The system's os-release: the file `WINGSUIT_OS_RELEASE` names (for
/// tests), then /etc/os-release, then /usr/lib/os-release.
pub fn read_os_release() -> Option<String> {
    let candidates: Vec<PathBuf> = match std::env::var_os("WINGSUIT_OS_RELEASE") {
        Some(path) => vec![PathBuf::from(path)],
        None => vec![
            PathBuf::from("/etc/os-release"),
            PathBuf::from("/usr/lib/os-release"),
        ],
    };
    candidates
        .iter()
        .find_map(|p| std::fs::read_to_string(p).ok())
}

/// The distribution this machine runs, as far as the table knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Distro {
    /// What /etc/os-release calls it, such as "Arch Linux".
    pub name: String,
    pub family: Option<&'static Family>,
    /// None when no known package manager is in sight.
    pub manager: Option<Manager>,
    /// Whether the package manager was recognised by the distribution
    /// (false: found as a program on the PATH).
    pub manager_from_family: bool,
}

impl Distro {
    pub fn detect() -> Self {
        let os = read_os_release().map(|t| parse_os_release(&t));
        let mut names: Vec<String> = Vec::new();
        if let Some(os) = &os {
            names.push(os.id.clone());
            names.extend(os.like.iter().cloned());
        }
        let family = FAMILIES
            .iter()
            .find(|f| f.ids.iter().any(|id| names.iter().any(|n| n == id)));
        let (manager, from_family) = match family.and_then(|f| f.manager) {
            Some(m) => (Some(m), true),
            None => (manager_on_path(std::env::var_os("PATH").as_deref()), false),
        };
        Distro {
            name: os
                .filter(|o| !o.pretty.is_empty())
                .map(|o| o.pretty)
                .unwrap_or_else(|| "an unknown distribution".into()),
            family,
            manager,
            manager_from_family: from_family,
        }
    }

    /// The packages wingsuit needs at run time, each with what is known.
    pub fn run_packages(&self) -> Vec<Package> {
        let names: &[&str] = self.family.map(|f| f.run_packages).unwrap_or(RUN_PACKAGES);
        names.iter().map(|name| self.package(name)).collect()
    }

    /// Asks the package manager whether a package is installed. Without an
    /// answer, looks for the files the package is there for.
    pub fn package(&self, name: &str) -> Package {
        let path = std::env::var_os("PATH").unwrap_or_default();
        self.package_in(name, path.as_os_str(), &data_dirs())
    }

    fn package_in(&self, name: &str, path: &std::ffi::OsStr, data_dirs: &[PathBuf]) -> Package {
        if let Some(query) = self.manager.and_then(Manager::query)
            && let Some(program) = find_program(query.program, path)
            && let Ok(output) = Command::new(program).args(query.args).arg(name).output()
        {
            return Package {
                name: name.to_string(),
                installed: Some((query.installed)(&output)),
                version: (query.version)(&output, name),
            };
        }
        let installed = find_files(name, path, data_dirs);
        let version = match (name, installed) {
            ("pipewire", Some(true)) => program_version("pipewire", path),
            _ => None,
        };
        Package {
            name: name.to_string(),
            installed,
            version,
        }
    }

    /// The command that installs these packages on this distribution, if
    /// the way is known.
    pub fn install_command(&self, packages: &[&str]) -> Option<String> {
        self.manager.map(|m| m.install(packages))
    }
}

/// Where the desktop's data lives, per the base directory specification.
fn data_dirs() -> Vec<PathBuf> {
    std::env::var_os("XDG_DATA_DIRS")
        .filter(|d| !d.is_empty())
        .map(|d| std::env::split_paths(&d).collect())
        .unwrap_or_else(|| {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        })
}

/// A package manager in sight on a distribution the table does not know.
pub fn manager_on_path(path: Option<&std::ffi::OsStr>) -> Option<Manager> {
    [
        ("pacman", Manager::Pacman),
        ("apt-get", Manager::Apt),
        ("dnf", Manager::Dnf),
        ("zypper", Manager::Zypper),
        ("apk", Manager::Apk),
        ("xbps-query", Manager::Xbps),
        ("portageq", Manager::Portage),
        ("nix", Manager::Nix),
    ]
    .into_iter()
    .find(|(program, _)| find_program(program, path.unwrap_or_default()).is_some())
    .map(|(_, manager)| manager)
}

/// A program's full path, the first one on this PATH.
fn find_program(program: &str, path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(&path)
        .map(|dir| dir.join(program))
        .find(|candidate| candidate.is_file())
}

/// Whether the files a run-time package is there for are on disk: the D-Bus
/// service of a portal, or the PipeWire program. None when neither is found
/// and nothing else can tell.
fn find_files(package: &str, path: &std::ffi::OsStr, data_dirs: &[PathBuf]) -> Option<bool> {
    let service = |name: &str| {
        data_dirs
            .iter()
            .map(|d| d.join("dbus-1/services").join(name))
            .any(|p| p.is_file())
    };
    match package {
        "xdg-desktop-portal" => Some(
            service("org.freedesktop.portal.Desktop.service")
                || find_program("xdg-desktop-portal", path).is_some(),
        ),
        "xdg-desktop-portal-kde" => Some(
            service("org.freedesktop.impl.portal.desktop.kde.service")
                || find_program("xdg-desktop-portal-kde", path).is_some()
                || [
                    "/usr/lib/xdg-desktop-portal-kde",
                    "/usr/libexec/xdg-desktop-portal-kde",
                ]
                .iter()
                .any(|p| PathBuf::from(p).is_file()),
        ),
        "pipewire" => Some(
            find_program("pipewire", path).is_some()
                || PathBuf::from("/usr/bin/pipewire").is_file(),
        ),
        _ => None,
    }
}

fn program_version(program: &str, path: &std::ffi::OsStr) -> Option<String> {
    let out = Command::new(find_program(program, path)?)
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let version = text.split_whitespace().last()?;
    looks_like_version(version).then(|| version.to_string())
}

/// "1.2.7", "6.7.4", "1.90.0": starts with a digit.
pub fn looks_like_version(text: &str) -> bool {
    text.bytes().next().is_some_and(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURES: &[(&str, Option<Manager>, &str)] = &[
        ("arch", Some(Manager::Pacman), "Arch Linux"),
        ("manjaro", Some(Manager::Pacman), "Manjaro Linux"),
        ("endeavouros", Some(Manager::Pacman), "EndeavourOS Linux"),
        ("steamos", Some(Manager::Pacman), "SteamOS 3.7.8"),
        ("debian", Some(Manager::Apt), "Debian GNU/Linux 13 (trixie)"),
        ("ubuntu", Some(Manager::Apt), "Ubuntu 24.04.2 LTS"),
        ("linuxmint", Some(Manager::Apt), "Linux Mint 22.1"),
        ("pop", Some(Manager::Apt), "Pop!_OS 22.04 LTS"),
        (
            "fedora",
            Some(Manager::Dnf),
            "Fedora Linux 41 (Workstation Edition)",
        ),
        (
            "almalinux",
            Some(Manager::Dnf),
            "AlmaLinux 9.5 (Teal Sulfur)",
        ),
        (
            "opensuse-tumbleweed",
            Some(Manager::Zypper),
            "openSUSE Tumbleweed",
        ),
        ("opensuse-leap", Some(Manager::Zypper), "openSUSE Leap 15.6"),
        ("nixos", Some(Manager::Nix), "NixOS 24.11 (Vicuna)"),
        ("alpine", Some(Manager::Apk), "Alpine Linux v3.21"),
        ("void", Some(Manager::Xbps), "Void Linux"),
        ("gentoo", Some(Manager::Portage), "Gentoo Linux"),
        ("solus", None, "Solus 4.6"),
    ];

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(format!(
            "{}/../../packaging/os-release.d/{name}",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("fixture")
    }

    fn classify(text: &str) -> Distro {
        let os = parse_os_release(text);
        let mut names = vec![os.id.clone()];
        names.extend(os.like.iter().cloned());
        let family = FAMILIES
            .iter()
            .find(|f| f.ids.iter().any(|id| names.iter().any(|n| n == id)));
        Distro {
            name: os.pretty,
            family,
            manager: family.and_then(|f| f.manager),
            manager_from_family: true,
        }
    }

    #[test]
    fn every_fixture_lands_in_its_family() {
        for (file, manager, pretty) in FIXTURES {
            let distro = classify(&fixture(file));
            assert_eq!(distro.name, *pretty, "{file}");
            assert_eq!(distro.manager, *manager, "{file}");
            assert_eq!(
                distro
                    .family
                    .map(|f| f.name == "Arch Linux and its derivatives")
                    .unwrap_or(false),
                *manager == Some(Manager::Pacman),
                "{file}"
            );
        }
    }

    #[test]
    fn an_unknown_distribution_takes_the_generic_path() {
        let os = parse_os_release("ID=kaos\nPRETTY_NAME=\"KaOS\"\n");
        assert_eq!(os.id, "kaos");
        assert_eq!(os.like, Vec::<String>::new());
        // Quoted and unquoted values read the same.
        let os = parse_os_release("ID=\"a\"\nID_LIKE=\"b c\"\nNAME=\"A B\"\n");
        assert_eq!(os.like, ["b", "c"]);
        assert_eq!(os.pretty, "A B", "PRETTY_NAME falls back to NAME");
        assert_eq!(parse_os_release("").pretty, "");
    }

    #[test]
    fn the_hints_speak_the_right_package_manager() {
        let pacman = classify(&fixture("arch"));
        assert_eq!(
            pacman
                .install_command(&["xdg-desktop-portal-kde", "pipewire"])
                .as_deref(),
            Some("sudo pacman -S --needed xdg-desktop-portal-kde pipewire")
        );
        let apt = classify(&fixture("ubuntu"));
        assert_eq!(
            apt.install_command(&["pipewire"]).as_deref(),
            Some("sudo apt install pipewire")
        );
        assert_eq!(
            classify(&fixture("fedora"))
                .install_command(&["pipewire"])
                .as_deref(),
            Some("sudo dnf install pipewire")
        );
        assert_eq!(
            classify(&fixture("opensuse-leap"))
                .install_command(&["pipewire"])
                .as_deref(),
            Some("sudo zypper install pipewire")
        );
        assert_eq!(
            classify(&fixture("alpine"))
                .install_command(&["pipewire"])
                .as_deref(),
            Some("sudo apk add pipewire")
        );
        assert_eq!(
            classify(&fixture("void"))
                .install_command(&["pipewire"])
                .as_deref(),
            Some("sudo xbps-install -S pipewire")
        );
        assert_eq!(
            classify(&fixture("solus")).install_command(&["pipewire"]),
            None
        );
    }

    #[test]
    fn every_family_has_what_the_wizard_needs() {
        for family in FAMILIES {
            assert!(!family.ids.is_empty());
            assert!(family.ids.iter().all(|id| !id.is_empty()));
            assert!(
                family
                    .run_packages
                    .iter()
                    .any(|p| p.contains("xdg-desktop-portal-kde")),
                "{}: the KDE portal is needed",
                family.name
            );
            assert!(family.run_packages.iter().any(|p| p.ends_with("pipewire")));
            assert!(
                family
                    .build_packages
                    .iter()
                    .any(|p| p.starts_with("pkgconf")
                        || *p == "pkg-config"
                        || p.contains("pkg-config"))
            );
        }
        // An id belongs to one family, or the first match would win silently.
        let mut seen = std::collections::HashSet::new();
        for family in FAMILIES {
            for id in family.ids {
                assert!(seen.insert(*id), "{id} is listed twice");
            }
        }
    }

    /// A throwaway directory of stand-in programs, first on the PATH.
    fn fake_bin(name: &str, script: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join(name);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).expect("fake program");
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
            .expect("executable");
        dir
    }

    #[test]
    fn the_package_manager_is_asked_and_its_answer_is_read() {
        let dir = fake_bin(
            "pacman",
            r#"[ "$1" = "-Q" ] || exit 2
case "$2" in
  xdg-desktop-portal-kde) echo "xdg-desktop-portal-kde 6.7.4"; exit 0 ;;
  pipewire) echo "pipewire 1.2.7"; exit 0 ;;
esac
echo "error: package '$2' was not found" >&2
exit 1"#,
        );
        let distro = Distro {
            name: "test".into(),
            family: FAMILIES.first(),
            manager: Some(Manager::Pacman),
            manager_from_family: true,
        };
        let packages: Vec<Package> = RUN_PACKAGES
            .iter()
            .map(|name| distro.package_in(name, &path_of(dir.path()), &[]))
            .collect();
        assert_eq!(
            packages
                .iter()
                .map(|p| (p.installed, p.version.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                (Some(true), Some("6.7.4")),
                (Some(false), None),
                (Some(true), Some("1.2.7"))
            ]
        );
        assert_eq!(packages[0].label(), "xdg-desktop-portal-kde 6.7.4");
    }

    #[test]
    fn rpm_versions_lose_their_release_and_architecture() {
        let dir = fake_bin(
            "rpm",
            r#"echo "xdg-desktop-portal-kde-6.3.4-1.fc41.x86_64""#,
        );
        let distro = Distro {
            name: "test".into(),
            family: FAMILIES.first(),
            manager: Some(Manager::Dnf),
            manager_from_family: true,
        };
        let package = distro.package_in("xdg-desktop-portal-kde", &path_of(dir.path()), &[]);
        assert_eq!(package.label(), "xdg-desktop-portal-kde 6.3.4");
        assert_eq!(package.installed, Some(true));
    }

    fn path_of(dir: &std::path::Path) -> std::ffi::OsString {
        std::env::join_paths([dir.to_path_buf(), PathBuf::from("/nonexistent")]).expect("PATH")
    }

    #[test]
    fn without_a_package_manager_the_files_are_looked_for() {
        let data = tempfile::tempdir().expect("temp dir");
        let services = data.path().join("dbus-1/services");
        std::fs::create_dir_all(&services).expect("services");
        std::fs::write(services.join("org.freedesktop.portal.Desktop.service"), "")
            .expect("service");
        let programs = fake_bin("pipewire", "echo \"pipewire 1.2.7\"");
        let distro = Distro {
            name: "test".into(),
            family: FAMILIES.first(),
            manager: Some(Manager::Nix),
            manager_from_family: true,
        };
        let path = path_of(programs.path());
        assert_eq!(
            distro
                .package_in("xdg-desktop-portal", &path, &[data.path().to_path_buf()])
                .installed,
            Some(true)
        );
        // Without the service file and without the program on the PATH: not found.
        assert_eq!(
            distro
                .package_in("xdg-desktop-portal", &path, &[])
                .installed,
            Some(false)
        );
        let pipewire = distro.package_in("pipewire", &path, &[]);
        assert_eq!(
            (pipewire.installed, pipewire.version.as_deref()),
            (Some(true), Some("1.2.7"))
        );
        assert_eq!(
            distro.package_in("something-else", &path, &[]).installed,
            None
        );
    }

    #[test]
    fn an_unknown_distribution_takes_the_manager_it_finds() {
        let dir = fake_bin("apt-get", "exit 0");
        let path = path_of(dir.path());
        assert_eq!(manager_on_path(Some(&path)), Some(Manager::Apt));
        assert_eq!(
            manager_on_path(Some(std::ffi::OsStr::new("/nonexistent"))),
            None
        );
    }
}
