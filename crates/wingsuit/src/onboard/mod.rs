//! `wingsuit onboard`: the first-run wizard. Eight parts, in order, one
//! question on a line, Enter takes the default. It can be run again at any
//! time: what is already done is skipped. With `--yes` every default is
//! taken and nothing is read. docs/onboarding.md shows the two screens.

mod desktop;
mod desktop_files;
mod distro;
pub mod local;
mod model;
mod terminal;
mod xdg;

use std::path::PathBuf;

use anyhow::Result;
use terminal::Terminal;
use wingsuit_core::config::{Config, Paths};

/// What the installer can decide for the wizard; None asks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    pub yes: bool,
    /// Download the two local models. Default: no.
    pub models: Option<bool>,
    /// Put a launcher on the desktop. Default: yes, when the folder exists.
    pub desktop_shortcut: Option<bool>,
    /// Start wingsuit at login. Default: no.
    pub autostart: Option<bool>,
}

/// The exit code when the user stops at the desktop check: nothing was
/// changed, and nothing should be started.
pub const STOPPED: i32 = 3;

const PARTS: usize = 8;

/// What the end of the wizard can report, collected on the way.
#[derive(Debug, Default)]
struct Done {
    model: Option<String>,
    key: bool,
    models: bool,
}

pub async fn run(options: Options) -> Result<i32> {
    let paths = Paths::discover().map_err(anyhow::Error::msg)?;
    let distro = distro::Distro::detect();
    let term = Terminal::new(options.yes);
    let mut done = Done::default();

    term.part(1, PARTS, "what it is");
    about(&term);

    // 2. The desktop, judged before anything is written.
    term.part(2, PARTS, "your desktop");
    let facts = desktop::gather(&distro).await;
    let report = desktop::judge(&facts, &distro);
    show_report(&term, &report);
    if !report.supported && !term.confirm("Continue anyway with the model and the settings?", false)
    {
        term.say("Stopped. Nothing was changed. Fix the desktop, then run: wingsuit onboard");
        return Ok(STOPPED);
    }

    // 3. The model.
    term.part(3, PARTS, "the model");
    let key_path = model::key_file(&paths);
    match model::setup(&term, &paths, &key_path).await {
        Ok(label) => {
            done.model = Some(label);
            done.key = key_path.is_file();
        }
        Err(e) => problem(
            &term,
            &format!("the model is not set up: {e}"),
            "wingsuit onboard",
        ),
    }

    // 4. Local models, optional.
    term.part(4, PARTS, "local models, optional");
    match local::offer(&term, &distro, &paths, &options).await {
        Ok(true) => done.models = true,
        Ok(false) => {}
        Err(e) => problem(
            &term,
            &format!("the local models are not set up: {e}"),
            "wingsuit onboard",
        ),
    }

    // 5. The desktop integration.
    term.part(5, PARTS, "desktop integration");
    if let Err(e) = integrate(&term, &options) {
        problem(
            &term,
            &format!("the launcher entry was not written: {e}"),
            "wingsuit onboard",
        );
    }

    // 6. Checks that move nothing.
    term.part(6, PARTS, "checks (nothing moves)");
    checks(&term, &paths, &report);

    // 7. The one offer that moves the pointer, off by default.
    term.part(7, PARTS, "desktop self test");
    if term.confirm(
        "It shares the screen and moves the pointer once in a small square. Run it now?",
        false,
    ) {
        match selftest().await {
            Ok(()) => {}
            Err(e) => problem(
                &term,
                &format!("the self test could not run: {e}"),
                "wingsuit selftest",
            ),
        }
    } else {
        term.say("Skipped. Any time later: wingsuit selftest");
    }

    term.part(8, PARTS, "done");
    the_end(&term, &paths, &key_path, &done);
    Ok(0)
}

fn about(term: &Terminal) {
    term.say(
        "wingsuit operates your desktop the way you would: it looks at the screen, decides a short plan and runs it while you watch.",
    );
    term.say("You can pause, steer or stop it at any time.");
    term.say("It asks you first before it:");
    term.note("- sends a message, buys something or deletes anything");
    term.note("- changes a system setting or runs a command");
    term.say("It never enters a password, a key or card details, and it will not touch a password manager.");
    term.say("Only the window you are working in is sent to the model, with every other window blanked out first.");
}

fn show_report(term: &Terminal, report: &desktop::Report) {
    for line in &report.lines {
        match line.mark {
            desktop::Mark::Ok => term.ok(&line.text),
            desktop::Mark::Missing => term.missing(&line.text),
            desktop::Mark::Info => term.say(&line.text),
        }
    }
    for fix in &report.fix {
        term.fix(fix);
    }
}

/// A part that failed: what went wrong, and the command that comes back to
/// it. The wizard goes on; the rest is still worth doing.
fn problem(term: &Terminal, what: &str, fix: &str) {
    term.missing(what);
    term.fix(format!("Fix it, then run: {fix}"));
}

async fn selftest() -> Result<()> {
    let exe = std::env::current_exe()?;
    let status = tokio::process::Command::new(exe)
        .arg("selftest")
        .status()
        .await?;
    if !status.success() {
        anyhow::bail!("it ended with {status}");
    }
    Ok(())
}

fn integrate(term: &Terminal, options: &Options) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let places = desktop_files::Places {
        data: xdg::data_home().ok_or_else(missing_home)?,
        config: xdg::config_home().ok_or_else(missing_home)?,
        desktop: xdg::desktop_dir(),
    };
    let desktop_shortcut = match options.desktop_shortcut {
        Some(wanted) => wanted,
        None if places.desktop.is_none() => false,
        None => term.confirm("Add a launcher to the desktop?", true),
    };
    let autostart = match options.autostart {
        Some(wanted) => wanted,
        None => term.confirm("Start wingsuit when you log in?", false),
    };
    let written = desktop_files::install(
        &exe,
        &places,
        &desktop_files::Wants {
            desktop_shortcut,
            autostart,
        },
    )?;
    term.ok(format!(
        "applications menu entry and icon: {}",
        xdg::show(&places.data.join("applications"))
    ));
    if let Some(path) = &written.desktop_shortcut {
        term.ok(format!("desktop launcher: {}", xdg::show(path)));
    }
    if written.autostart.is_some() {
        term.ok("wingsuit starts when you log in");
    }
    term.say("For a shortcut from anywhere: press \"Bind Super+Space\" in the chat window and accept KDE's dialog once.");
    Ok(())
}

fn missing_home() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::NotFound, "no home directory")
}

fn checks(term: &Terminal, paths: &Paths, report: &desktop::Report) {
    let config = paths.config_file();
    match Config::load(&config) {
        Ok(Some(cfg)) => {
            let loop_name = format!("{:?}", cfg.agent.r#loop).to_ascii_lowercase();
            match cfg.policy() {
                Ok(_) => term.ok(format!(
                    "settings: {}, loop \"{loop_name}\"",
                    xdg::show(&config)
                )),
                Err(e) => term.missing(format!("settings: {e}")),
            }
            match cfg.build_provider() {
                Ok(provider) => {
                    let host = provider
                        .endpoint()
                        .and_then(wingsuit_core::provider::host_of)
                        .unwrap_or_else(|| "this machine".into());
                    term.ok(format!("model: {} at {host}", cfg.provider.model));
                }
                Err(e) => {
                    term.missing(format!("model: {e}"));
                    term.fix("Add a key: wingsuit onboard, or put it in the environment variable the settings name");
                }
            }
        }
        Ok(None) => {
            term.missing(format!("settings: none yet at {}", xdg::show(&config)));
            term.fix("wingsuit config init");
        }
        Err(e) => {
            term.missing(format!("settings: {e}"));
            term.fix("Fix the file, or move it away, then: wingsuit config check");
        }
    }
    if report.ready {
        term.ok(format!("desktop: {}", report.lines[0].text));
    } else {
        term.missing("desktop: not ready yet, see part 2 above");
    }
}

fn the_end(term: &Terminal, paths: &Paths, key_path: &std::path::Path, done: &Done) {
    term.say("Start:       wingsuit chat");
    term.say(format!("Settings:    {}", xdg::show(&paths.config_file())));
    if done.key {
        term.say(format!("Key:         {}", xdg::show(key_path)));
    }
    if done.models {
        term.say(format!(
            "Models:      {}",
            xdg::show(
                &local::models_dir()
                    .unwrap_or_else(|| PathBuf::from("~/.local/share/wingsuit/models"))
            )
        ));
    }
    term.say(format!("Record:      {}", xdg::show(&paths.audit_dir())));
    term.say("Other loop:  [agent] loop = \"turn\" in the settings, one look per action");
    let installer = xdg::home().map(|h| h.join(".local/opt/wingsuit/install.sh"));
    match installer.filter(|p| p.is_file()) {
        Some(path) => term.say(format!("Remove:      sh {} --uninstall", xdg::show(&path))),
        None => term.say("Remove:      cargo uninstall wingsuit, and delete the files above"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_options_default_to_asking() {
        let options = Options::default();
        assert!(!options.yes);
        assert_eq!(options.models, None);
        assert_eq!(options.desktop_shortcut, None);
        assert_eq!(options.autostart, None);
    }
}
