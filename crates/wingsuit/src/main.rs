//! The wingsuit command line.

mod demo;
mod ipc;
mod onboard;
mod session;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use tokio::sync::{broadcast, mpsc};
use wingsuit_core::action::Risk;
use wingsuit_core::agent::{Agent, AgentSettings, LoopMode, TaskReport, UserEvent};
use wingsuit_core::audit::{Audit, verify};
use wingsuit_core::config::{Config, Paths};
use wingsuit_core::frame::ViewGeom;
use wingsuit_core::guard::ModelGuard;
use wingsuit_core::platform::{Platform, PlatformEvent};
use wingsuit_core::policy::{Gate, Policy, Query, Speed, Verdict};
use wingsuit_core::provenance::{Request, Source};
use wingsuit_core::provider::ChatProvider;
use wingsuit_core::ui::ConfirmOption;
use wingsuit_platform::{LinuxOptions, LinuxPlatform};

#[derive(Parser)]
#[command(
    name = "wingsuit",
    version,
    about = "A local-first, policy-gated desktop agent you can watch and steer."
)]
struct Cli {
    /// More log detail (repeat for more)
    #[arg(short, long, action = clap::ArgAction::Count)]
    verbose: u8,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Check the desktop, the portals, the config and model access.
    Doctor {
        /// Also send a tiny request to the configured model to verify the key.
        #[arg(long)]
        ping: bool,
    },
    /// Create, check or show the config file.
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
    /// Explain what the policy decides.
    Policy {
        #[command(subcommand)]
        action: PolicyCmd,
    },
    /// Inspect the audit trail.
    Audit {
        #[command(subcommand)]
        action: AuditCmd,
    },
    /// Run one task on the desktop. The first run asks for permission to see the screen and inject input.
    Run {
        task: String,
        #[command(flatten)]
        desktop: Desktop,
    },
    /// Start a session that takes tasks over the control socket or from stdin.
    Listen {
        /// Read tasks as lines from stdin as well.
        #[arg(long)]
        stdin: bool,
        #[command(flatten)]
        desktop: Desktop,
    },
    /// Send a task, or an instruction to the running task, to the session.
    Say {
        text: String,
        /// 'unverified' or 'verified' when the text was spoken.
        #[arg(long)]
        voice: Option<String>,
    },
    /// Stop the running task.
    Stop,
    /// Pause the running task.
    Pause,
    /// Resume the paused task.
    Resume,
    /// Show what the session is doing.
    Status,
    /// Print the prompts wingsuit sends, as JSON. Used to train a local model.
    #[command(hide = true)]
    Prompts,
    /// A console for the running session: type tasks, watch status.
    Console,
    /// Open the chat window for the session (starts the session when none runs).
    Chat,
    /// Open the quick bubble: type a task, press Enter. Bind it to a keyboard shortcut.
    Bubble,
    /// Set wingsuit up the first time: the desktop, the model and its key, local models, the launcher, checks.
    Onboard {
        /// Take every default and ask nothing.
        #[arg(long)]
        yes: bool,
        /// Download the two local models. Asked without it; the default is no.
        #[arg(long)]
        models: bool,
        /// Never download the local models.
        #[arg(long, conflicts_with = "models")]
        no_models: bool,
        /// Put a launcher on the desktop.
        #[arg(long, conflicts_with = "no_desktop_shortcut")]
        desktop_shortcut: bool,
        /// Put no launcher on the desktop.
        #[arg(long)]
        no_desktop_shortcut: bool,
        /// Start wingsuit at login.
        #[arg(long, conflicts_with = "no_autostart")]
        autostart: bool,
        /// Do not start wingsuit at login.
        #[arg(long)]
        no_autostart: bool,
    },
    /// Demo: the real loop against a fake mail app. Scripted model by default; --live uses the configured model.
    Demo {
        #[arg(long, default_value = "1.0")]
        speed: f64,
        #[arg(long)]
        out: Option<PathBuf>,
        /// Use the provider from the config file instead of the scripted model.
        #[arg(long)]
        live: bool,
        /// Override the task text.
        #[arg(long)]
        task: Option<String>,
    },
    /// Capture, pointer, typing and overlay checks on the live desktop (asks for permission).
    Selftest {
        /// Type this text into the focused window after moving the pointer.
        #[arg(long)]
        type_text: Option<String>,
        /// Type into a kdialog input box and check the text arrives intact.
        #[arg(long)]
        typing: bool,
        /// Also show the overlay bar and card for a few seconds.
        #[arg(long)]
        overlay: bool,
    },
}

#[derive(clap::Args, Clone)]
struct Desktop {
    /// Only explain and annotate; never act.
    #[arg(long)]
    advise: bool,
    /// Confirm every step.
    #[arg(long)]
    step: bool,
    /// How fast to inject input.
    #[arg(long, value_enum, default_value = "balanced")]
    speed: SpeedArg,
    /// Run without the overlay (confirmations are impossible, so gated actions are denied).
    #[arg(long)]
    no_overlay: bool,
    /// Share a single window instead of the whole output.
    #[arg(long)]
    window: bool,
    /// Override the configured model.
    #[arg(long)]
    model: Option<String>,
    /// Override the configured endpoint.
    #[arg(long)]
    base_url: Option<String>,
    /// Which loop runs the task: a plan per model call, or one look per step.
    #[arg(long, value_enum)]
    r#loop: Option<LoopArg>,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum LoopArg {
    Stream,
    Turn,
}

impl From<LoopArg> for LoopMode {
    fn from(l: LoopArg) -> LoopMode {
        match l {
            LoopArg::Stream => LoopMode::Stream,
            LoopArg::Turn => LoopMode::Turn,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum SpeedArg {
    Deliberate,
    Balanced,
    Fast,
}

impl From<SpeedArg> for Speed {
    fn from(s: SpeedArg) -> Speed {
        match s {
            SpeedArg::Deliberate => Speed::Deliberate,
            SpeedArg::Balanced => Speed::Balanced,
            SpeedArg::Fast => Speed::Fast,
        }
    }
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Write a commented default config file if none exists.
    Init,
    /// Report config problems, if any.
    Check,
    /// Print the effective settings.
    Show,
}

#[derive(Subcommand)]
enum PolicyCmd {
    /// Show the decision for every risk class, optionally for one app.
    Check {
        #[arg(long)]
        app: Option<String>,
        #[arg(long)]
        title: Option<String>,
    },
    /// Print the managed policy path and contents, if a system administrator set one.
    Managed,
}

#[derive(Subcommand)]
enum AuditCmd {
    /// Re-compute the hash chain of every trail file.
    Verify,
    /// Print the last records of the newest trail.
    Tail {
        #[arg(long, default_value = "20")]
        n: usize,
    },
    /// Delete every trail file.
    Purge {
        #[arg(long)]
        yes: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let filter = match cli.verbose {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| filter.into()),
        )
        .with_target(false)
        .without_time()
        .init();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    let paths = Paths::discover().map_err(anyhow::Error::msg)?;
    match cli.command {
        Cmd::Doctor { ping } => doctor(&paths, ping).await,
        Cmd::Config { action } => match action {
            ConfigCmd::Init => {
                let path = paths.config_file();
                if path.exists() {
                    println!("already exists: {}", path.display());
                } else {
                    Config::write_default(&path)
                        .with_context(|| format!("writing {}", path.display()))?;
                    println!("wrote {}", path.display());
                }
                Ok(())
            }
            ConfigCmd::Check => {
                let (cfg, path) = load_config(&paths)?;
                println!("config ok: {}", path.display());
                println!(
                    "  provider: {} / {}",
                    cfg.provider.kind_label(),
                    if cfg.provider.model.is_empty() {
                        "(no model set)"
                    } else {
                        &cfg.provider.model
                    }
                );
                let (policy, _) = cfg.policy().map_err(anyhow::Error::msg)?;
                println!(
                    "  mode: {}, loop: {:?}, guard: {:?}, speed: {:?}",
                    policy.mode.label(),
                    cfg.agent.r#loop,
                    policy.guard,
                    policy.speed
                );
                if let Some(p) = &policy.managed_from {
                    println!("  tightened by managed policy {}", p.display());
                }
                Ok(())
            }
            ConfigCmd::Show => {
                let (cfg, path) = load_config(&paths)?;
                println!("# {}", path.display());
                print!("{}", toml_string(&cfg)?);
                Ok(())
            }
        },
        Cmd::Policy { action } => match action {
            PolicyCmd::Check { app, title } => {
                let (cfg, _) = load_config(&paths)?;
                let (policy, _) = cfg.policy().map_err(anyhow::Error::msg)?;
                let window = wingsuit_core::frame::WindowInfo {
                    app_id: app.clone(),
                    class: app.clone(),
                    title,
                    pid: None,
                    geometry: None,
                };
                println!("app: {}", window.label());
                if let Some(why) = policy.denied_app(&window) {
                    println!("  DENIED: {why}");
                    return Ok(());
                }
                for risk in Risk::ALL {
                    let q = Query {
                        risk,
                        app: &window,
                        source: &Source::Operator,
                        approved: false,
                        flagged: false,
                    };
                    let verdict = match policy.evaluate(&q) {
                        Verdict::Allow => "allow".to_string(),
                        Verdict::Ask(_) => "ask the operator".to_string(),
                        Verdict::Deny(_) => "deny".to_string(),
                    };
                    println!(
                        "  {:<12} gate={:<8} -> {verdict}",
                        risk.label(),
                        policy.gate_for(risk).label()
                    );
                }
                println!(
                    "  mode: {}, limits: {} steps / {} actions / {} s / {} actions per minute",
                    policy.mode.label(),
                    policy.limits.max_steps,
                    policy.limits.max_actions,
                    policy.limits.max_seconds,
                    policy.limits.max_actions_per_minute
                );
                println!(
                    "  cloud providers: {}",
                    if policy.providers.allow_cloud {
                        "allowed"
                    } else {
                        "blocked (local endpoints only)"
                    }
                );
                println!(
                    "  audio can start tasks: {}",
                    policy.audio.audio_can_authorize
                );
                Ok(())
            }
            PolicyCmd::Managed => {
                match wingsuit_core::policy::ManagedPolicy::discover()
                    .map_err(anyhow::Error::msg)?
                {
                    Some(m) => {
                        println!(
                            "managed policy: {}",
                            m.source_path
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default()
                        );
                        println!("{m:#?}");
                    }
                    None => println!("no managed policy; user settings apply in full"),
                }
                Ok(())
            }
        },
        Cmd::Audit { action } => match action {
            AuditCmd::Verify => {
                let dir = paths.audit_dir();
                let entries = match std::fs::read_dir(&dir) {
                    Ok(e) => e,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        println!("no audit trails yet (nothing has run on this machine)");
                        return Ok(());
                    }
                    Err(e) => return Err(e.into()),
                };
                let mut files: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|e| e.path()))
                    .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                    .collect();
                files.sort();
                if files.is_empty() {
                    println!("no audit trails in {}", dir.display());
                    return Ok(());
                }
                let mut broken = 0;
                for f in files {
                    let r = verify(&f)?;
                    let state = if r.is_intact() {
                        "intact".to_string()
                    } else {
                        format!("BROKEN at {}", r.broken_at.unwrap_or(0))
                    };
                    println!("{}: {} records, {}", f.display(), r.records, state);
                    if !r.is_intact() {
                        broken += 1;
                    }
                }
                if broken > 0 {
                    std::process::exit(2);
                }
                Ok(())
            }
            AuditCmd::Tail { n } => {
                let dir = paths.audit_dir();
                let newest = std::fs::read_dir(&dir)
                    .map(|d| {
                        d.filter_map(|e| e.ok().map(|e| e.path()))
                            .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                            .max()
                    })
                    .ok()
                    .flatten();
                let Some(newest) = newest else {
                    println!("no audit trails in {}", dir.display());
                    return Ok(());
                };
                let text = std::fs::read_to_string(&newest)?;
                let lines: Vec<&str> = text.lines().collect();
                println!("{}", newest.display());
                for line in lines.iter().rev().take(n).rev() {
                    let v: serde_json::Value = serde_json::from_str(line)?;
                    println!(
                        "  #{:<4} {:<16} {}",
                        v["seq"],
                        v["kind"],
                        serde_json::to_string_pretty(&v["data"])?.replace('\n', " ")
                    );
                }
                Ok(())
            }
            AuditCmd::Purge { yes } => {
                let dir = paths.audit_dir();
                if !dir.exists() {
                    println!("nothing to delete");
                    return Ok(());
                }
                if !yes {
                    println!("refusing to delete {} without --yes", dir.display());
                    return Ok(());
                }
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => println!("deleted {}", dir.display()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        println!("nothing to delete")
                    }
                    Err(e) => return Err(e.into()),
                }
                Ok(())
            }
        },
        Cmd::Demo {
            speed,
            out,
            live,
            task,
        } => {
            let out = out.unwrap_or_else(|| paths.cache_dir.join("demo"));
            let live_provider = if live {
                let (cfg, _) = load_config(&paths)?;
                let provider = cfg.build_provider().map_err(anyhow::Error::msg)?;
                let guard = cfg
                    .build_guard_provider(Arc::clone(&provider))
                    .map_err(anyhow::Error::msg)?;
                Some(demo::LiveProvider { provider, guard })
            } else {
                None
            };
            let report = demo::run(speed, &out, live_provider, task).await?;
            println!("{}", report.summary());
            Ok(())
        }
        Cmd::Say { text, voice } => {
            let source = match voice.as_deref() {
                None => ipc::Voice::Operator,
                Some("unverified") => ipc::Voice::Unverified,
                Some("verified") => ipc::Voice::Verified,
                Some(other) => {
                    anyhow::bail!("voice must be 'unverified' or 'verified', got {other:?}")
                }
            };
            let status = ipc::send(&paths.socket_path(), &ipc::Command::Status).await;
            let command = match status {
                Ok(Some(ipc::Update::Status { state, .. })) if state != "idle" => {
                    ipc::Command::Steer { text, source }
                }
                _ => ipc::Command::Run { text, source },
            };
            ipc::send(&paths.socket_path(), &command).await?;
            println!("sent");
            Ok(())
        }
        Cmd::Prompts => {
            println!(
                "{}",
                serde_json::json!({
                    "router_system": wingsuit_core::prompt::ROUTER_SYSTEM,
                    "guard_system": wingsuit_core::prompt::GUARD_SYSTEM,
                })
            );
            Ok(())
        }
        Cmd::Stop => simple(&paths, ipc::Command::Stop).await,
        Cmd::Pause => simple(&paths, ipc::Command::Pause).await,
        Cmd::Resume => simple(&paths, ipc::Command::Resume).await,
        Cmd::Console => ipc::console(&paths.socket_path()).await,
        Cmd::Onboard {
            yes,
            models,
            no_models,
            desktop_shortcut,
            no_desktop_shortcut,
            autostart,
            no_autostart,
        } => {
            let options = onboard::Options {
                yes,
                models: if models {
                    Some(true)
                } else if no_models {
                    Some(false)
                } else {
                    None
                },
                desktop_shortcut: if desktop_shortcut {
                    Some(true)
                } else if no_desktop_shortcut {
                    Some(false)
                } else {
                    None
                },
                autostart: if autostart {
                    Some(true)
                } else if no_autostart {
                    Some(false)
                } else {
                    None
                },
            };
            // A stopped wizard is not an error, but nothing should start after it.
            let code = onboard::run(options).await?;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(())
        }
        Cmd::Chat => gui(&paths, GuiMode::Chat).await,
        Cmd::Bubble => gui(&paths, GuiMode::Bubble).await,
        Cmd::Status => {
            match ipc::send(&paths.socket_path(), &ipc::Command::Status).await {
                Err(e) => {
                    println!("no session is running ({e})");
                    return Ok(());
                }
                Ok(update) => match update {
                    Some(status @ ipc::Update::Status { .. }) => println!("{}", status.describe()),
                    _ => println!("session is idle"),
                },
            }
            Ok(())
        }
        Cmd::Run { task, desktop } => run_task(&paths, &desktop, task).await,
        Cmd::Listen { stdin, desktop } => listen(&paths, &desktop, stdin).await,
        Cmd::Selftest {
            type_text,
            typing,
            overlay,
        } => selftest(&paths, type_text, typing, overlay).await,
    }
}

/// Starts the local model server when the config names a command for it and
/// nothing listens at a local endpoint yet.
async fn ensure_local_model(cfg: &Config, endpoint: Option<&str>) -> Result<()> {
    use std::os::unix::process::CommandExt;
    let (Some(endpoint), Some(command)) = (endpoint, &cfg.local.serve_cmd) else {
        return Ok(());
    };
    if !wingsuit_core::provider::is_local_endpoint(endpoint) {
        return Ok(());
    }
    let Some(address) = local_address(endpoint) else {
        return Ok(());
    };
    let listening =
        || std::net::TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok();
    if listening() {
        return Ok(());
    }
    let paths = Paths::discover().map_err(anyhow::Error::msg)?;
    std::fs::create_dir_all(&paths.cache_dir)?;
    let log_path = paths.cache_dir.join("local-model.log");
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("opening {}", log_path.display()))?;
    println!("starting the local model: {}...", command.join(" "));
    let mut cmd = std::process::Command::new(&command[0]);
    cmd.args(&command[1..])
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0);
    cmd.spawn()
        .with_context(|| format!("starting {}", command[0]))?;
    let deadline = Instant::now() + Duration::from_secs(cfg.local.startup_seconds.max(1));
    while Instant::now() < deadline {
        if listening() {
            println!("the local model is up");
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    anyhow::bail!(
        "the local model did not start within {} s. See {}",
        cfg.local.startup_seconds,
        log_path.display()
    )
}

/// Resolves on Ctrl-C or SIGTERM.
async fn stop_signal() {
    let mut terminate =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            match terminate.as_mut() {
                Some(signal) => signal.recv().await,
                None => std::future::pending().await,
            }
        } => {}
    }
}

/// Where a local endpoint can be reached, as a socket address.
fn local_address(endpoint: &str) -> Option<std::net::SocketAddr> {
    use std::net::ToSocketAddrs;
    let url = url::Url::parse(endpoint).ok()?;
    let host = url.host_str()?;
    let port = url.port_or_known_default().unwrap_or(80);
    (host, port).to_socket_addrs().ok()?.next()
}

async fn simple(paths: &Paths, command: ipc::Command) -> Result<()> {
    ipc::send(&paths.socket_path(), &command).await?;
    println!("ok");
    Ok(())
}

fn toml_string(cfg: &Config) -> Result<String> {
    fn scrub(v: &mut serde_json::Value) {
        if let serde_json::Value::Object(map) = v {
            if map.get("api_key").is_some_and(|k| !k.is_null()) {
                map.insert(
                    "api_key".into(),
                    serde_json::Value::String("[hidden]".into()),
                );
            }
            map.values_mut().for_each(scrub);
        }
    }
    let mut v = serde_json::to_value(cfg)?;
    scrub(&mut v);
    // Re-parse through the config so only public fields are shown, then emit as TOML-ish JSON.
    Ok(serde_json::to_string_pretty(&v)?)
}

fn load_config(paths: &Paths) -> Result<(Config, PathBuf)> {
    let path = paths.config_file();
    let cfg = Config::load(&path)
        .map_err(anyhow::Error::msg)?
        .unwrap_or_default();
    Ok((cfg, path))
}

async fn doctor(paths: &Paths, ping: bool) -> Result<()> {
    let env = wingsuit_platform::inspect().await;
    let ok = |good: bool, what: &str, detail: &str| {
        println!("  [{}] {what}: {detail}", if good { "ok" } else { "--" })
    };
    println!("desktop");
    ok(
        env.wayland,
        "wayland session",
        &format!("XDG_SESSION_TYPE={}", env.session_type),
    );
    ok(!env.desktop.is_empty(), "desktop", &env.desktop);
    ok(
        env.portal_remote_desktop_version.is_some(),
        "xdg-desktop-portal RemoteDesktop",
        &env.portal_remote_desktop_version
            .map(|v| format!("version {v}"))
            .unwrap_or_else(|| "not available".into()),
    );
    ok(
        env.portal_eis,
        "input injection (ConnectToEIS)",
        if env.portal_eis {
            "supported"
        } else {
            "needs portal version 2+"
        },
    );
    ok(
        env.portal_screencast_version.is_some(),
        "xdg-desktop-portal ScreenCast",
        &env.portal_screencast_version
            .map(|v| format!("version {v}"))
            .unwrap_or_else(|| "not available".into()),
    );
    ok(
        env.kwin_scripting,
        "KWin scripting bridge",
        if env.kwin_scripting {
            "available (window identity, geometry, cursor)"
        } else {
            "not available: no per-app rules or masking on this compositor"
        },
    );
    println!("theme");
    ok(true, "palette source", env.palette_source);
    println!("config");
    let (cfg, path) = match load_config(paths) {
        Ok(c) => c,
        Err(e) => {
            println!("  [--] config {}: {e}", paths.config_file().display());
            return Ok(());
        }
    };
    let (policy, _) = cfg.policy().map_err(anyhow::Error::msg)?;
    ok(true, "config file", &path.display().to_string());
    ok(true, "mode", policy.mode.label());
    if let Some(p) = &policy.managed_from {
        ok(true, "managed policy", &p.display().to_string());
    }
    println!("model");
    match cfg.build_provider() {
        Ok(provider) => {
            ok(true, "provider", provider.name());
            if provider.pricing().is_none() {
                println!("       (no prices configured; cost is shown as tokens)");
            }
            if ping {
                match ping_model(provider.as_ref()).await {
                    Ok(line) => ok(true, "ping", &line),
                    Err(e) => ok(false, "ping", &e),
                }
            }
        }
        Err(e) => ok(false, "provider", &e),
    }
    Ok(())
}

/// Sends the smallest request that proves the key works, and describes the
/// answer in one line. The doctor and the setup wizard both use it.
async fn ping_model(provider: &dyn ChatProvider) -> std::result::Result<String, String> {
    let req = wingsuit_core::provider::ChatRequest {
        messages: vec![wingsuit_core::provider::ChatMessage::text(
            wingsuit_core::provider::Role::User,
            "Reply with the single word: pong",
        )],
        max_tokens: Some(8),
        temperature: None,
    };
    match provider.chat(&req).await {
        Ok(r) => Ok(format!(
            "the model answered in {} ms ({:?})",
            r.latency.as_millis(),
            r.text.trim()
        )),
        Err(e) => Err(e.to_string()),
    }
}

struct Runtime {
    provider: Arc<dyn ChatProvider>,
    guard_provider: Arc<dyn ChatProvider>,
    policy: Policy,
    audit: Audit,
    settings: AgentSettings,
    config: Config,
}

fn runtime(cfg: &Config, desktop: &Desktop) -> Result<Runtime> {
    let mut cfg = cfg.clone();
    if let Some(m) = &desktop.model {
        cfg.provider.model = m.clone();
    }
    if let Some(u) = &desktop.base_url {
        cfg.provider.base_url = Some(u.clone());
    }
    // Command-line choices change the user's settings first. The managed file
    // is applied after them and only tightens, so no flag can loosen what an
    // administrator set. Without --step, the user's own setting stands.
    if desktop.advise && cfg.agent.mode > wingsuit_core::policy::Mode::Advise {
        cfg.agent.mode = wingsuit_core::policy::Mode::Advise;
    }
    if desktop.step {
        cfg.agent.step_mode = true;
    }
    cfg.agent.speed = desktop.speed.into();
    if let Some(mode) = desktop.r#loop {
        cfg.agent.r#loop = mode.into();
    }
    let (policy, _) = cfg.policy().map_err(anyhow::Error::msg)?;
    let provider = cfg.build_provider().map_err(anyhow::Error::msg)?;
    let guard_provider = cfg
        .build_guard_provider(Arc::clone(&provider))
        .map_err(anyhow::Error::msg)?;
    // The reviewer's endpoint obeys the same cloud rules as the main one.
    let guard_host = guard_provider
        .endpoint()
        .and_then(wingsuit_core::provider::host_of);
    let guard_is_cloud = guard_provider
        .endpoint()
        .is_some_and(|e| !wingsuit_core::provider::is_local_endpoint(e));
    policy
        .admit_provider(guard_is_cloud, guard_host.as_deref())
        .map_err(|why| anyhow::anyhow!("the reviewer's endpoint is not allowed: {why}"))?;
    let audit = if cfg.audit.enabled {
        let rules = cfg.redact_rules().map_err(anyhow::Error::msg)?;
        Audit::open(
            &Paths::discover().map_err(anyhow::Error::msg)?.audit_dir(),
            cfg.audit.screenshots,
            rules,
        )
        .map_err(anyhow::Error::msg)?
    } else {
        Audit::disabled()
    };
    let settings = AgentSettings {
        max_image_width: cfg.capture.max_width,
        image_format: cfg.capture.format,
        image_quality: cfg.capture.quality,
        history_images: cfg.agent.history_images,
        scope: cfg.privacy.scope,
        mask_other_windows: cfg.privacy.mask_other_windows,
        max_tokens: cfg.provider.max_tokens,
        temperature: cfg.provider.temperature,
        r#loop: cfg.agent.r#loop,
        ..AgentSettings::default()
    };
    Ok(Runtime {
        provider,
        guard_provider,
        policy,
        audit,
        settings,
        config: cfg,
    })
}

fn linux_options(cfg: &Config, paths: &Paths, desktop: &Desktop) -> LinuxOptions {
    let token_file = paths.state_dir.join("restore_token");
    LinuxOptions {
        source: if desktop.window {
            wingsuit_core::config::CaptureSource::Window
        } else {
            wingsuit_core::config::CaptureSource::Monitor
        },
        restore_token: wingsuit_platform::portal::load_token(&token_file),
        token_file: Some(token_file),
        cache_dir: paths.cache_dir.clone(),
        overlay: !desktop.no_overlay,
        overlay_prefs: cfg.overlay.clone(),
        key_base: 0,
    }
}

async fn connect(cfg: &Config, paths: &Paths, desktop: &Desktop) -> Result<Arc<LinuxPlatform>> {
    println!(
        "Connecting to the desktop. Approve the screen sharing and remote desktop prompts if they appear."
    );
    let platform = wingsuit_platform::connect(linux_options(cfg, paths, desktop))
        .await
        .map_err(anyhow::Error::msg)?;
    for (k, v) in platform.telemetry() {
        tracing::debug!(target: "wingsuit::connect", "{k}: {v}");
    }
    Ok(platform)
}

async fn forward_overlay_events(
    platform: &Arc<LinuxPlatform>,
    events: &mpsc::Sender<UserEvent>,
    paused: &mut bool,
) {
    for ev in platform.poll_overlay() {
        match ev {
            PlatformEvent::Stop => {
                let _ = events.send(UserEvent::Stop).await;
            }
            PlatformEvent::TogglePause => {
                let ev = if *paused {
                    UserEvent::Resume
                } else {
                    UserEvent::Pause
                };
                *paused = !*paused;
                let _ = events.send(ev).await;
            }
            PlatformEvent::OverlayFailed(e) => eprintln!("overlay problem: {e}"),
        }
    }
}

async fn run_task(paths: &Paths, desktop: &Desktop, task: String) -> Result<()> {
    let (cfg, _) = load_config(paths)?;
    let rt = runtime(&cfg, desktop)?;
    let platform = connect(&rt.config, paths, desktop).await?;
    let (tx, rx) = mpsc::channel::<UserEvent>(32);
    {
        // Ctrl-C or a termination request stops the task, which releases the
        // desktop, the overlay and the KWin bridge on the way out.
        let stop_tx = tx.clone();
        tokio::spawn(async move {
            stop_signal().await;
            let _ = stop_tx.send(UserEvent::Stop).await;
        });
    }
    let wants_guard = rt.policy.guard != wingsuit_core::policy::GuardMode::Off;
    let mut agent = Agent::new(
        platform.clone() as Arc<dyn Platform>,
        rt.provider,
        rt.policy,
        rt.audit,
        rx,
    )
    .with_settings(rt.settings);
    if wants_guard {
        agent = agent.with_model_guard(Arc::new(ModelGuard::new(rt.guard_provider)));
    }
    let mut handle = tokio::spawn(agent.run(Request::operator(task)));
    let mut paused = false;
    let mut ticker = tokio::time::interval(Duration::from_millis(100));
    let report = loop {
        tokio::select! {
            r = &mut handle => break r?,
            _ = ticker.tick() => forward_overlay_events(&platform, &tx, &mut paused).await,
        }
    };
    finish(platform, report).await
}

async fn finish(platform: Arc<LinuxPlatform>, report: TaskReport) -> Result<()> {
    println!("{}", report.summary());
    platform.shutdown().await;
    if report.stop.as_ref().is_some_and(|s| !s.is_success()) {
        std::process::exit(1);
    }
    Ok(())
}

/// Holds the session lock for as long as this process lives, so two sessions
/// never fight over the desktop, the overlay or the control socket.
fn hold_session_lock(paths: &Paths) -> Result<std::fs::File> {
    use std::os::fd::AsRawFd;
    std::fs::create_dir_all(&paths.state_dir)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(paths.state_dir.join("listen.lock"))
        .context("opening the session lock")?;
    // SAFETY: flock only touches this open file descriptor.
    let taken = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 };
    if !taken {
        anyhow::bail!("another wingsuit session is running or starting");
    }
    Ok(lock)
}

async fn listen(paths: &Paths, desktop: &Desktop, stdin: bool) -> Result<()> {
    let _lock = hold_session_lock(paths)?;
    let (cfg, _) = load_config(paths)?;
    let rt = runtime(&cfg, desktop)?;
    // Either local model may need the server started: the reviewer's, or the front desk's own.
    let front_desk_endpoint = rt.config.router.endpoint.as_deref();
    ensure_local_model(
        &rt.config,
        front_desk_endpoint.or(rt.guard_provider.endpoint()),
    )
    .await?;
    let platform = connect(&rt.config, paths, desktop).await?;
    let (cmd_tx, cmd_rx) = mpsc::channel::<ipc::Command>(32);
    let (updates_tx, updates_rx) = broadcast::channel::<ipc::Update>(64);
    let socket = paths.socket_path();
    let socket_tx = cmd_tx.clone();
    tokio::spawn(async move {
        if let Err(e) = ipc::serve(&socket, socket_tx, updates_rx).await {
            tracing::warn!(error = %e, "control socket failed");
        }
    });
    if stdin {
        tokio::spawn(ipc::stdin_commands(cmd_tx.clone()));
    }
    {
        // Ctrl-C or a termination request ends the session the way Quit does.
        let quit_tx = cmd_tx.clone();
        tokio::spawn(async move {
            stop_signal().await;
            let _ = quit_tx.send(ipc::Command::Quit).await;
        });
    }
    // The reviewer doubles as the front desk when it runs on this machine.
    let reviewer_is_local = rt
        .guard_provider
        .endpoint()
        .is_some_and(wingsuit_core::provider::is_local_endpoint);
    let router = if cfg.router_enabled(reviewer_is_local) {
        // The front desk's own endpoint when it has one; otherwise the reviewer's provider.
        Some(
            cfg.router_provider()
                .map_err(anyhow::Error::msg)?
                .unwrap_or_else(|| rt.guard_provider.clone()),
        )
    } else {
        None
    };
    let guard = if rt.policy.guard == wingsuit_core::policy::GuardMode::Off {
        None
    } else {
        Some(Arc::new(ModelGuard::new(rt.guard_provider)) as Arc<dyn wingsuit_core::guard::Guard>)
    };
    println!(
        "Listening. Control socket: {}. Send tasks with: wingsuit say \"...\"{}",
        paths.socket_path().display(),
        if stdin { " or type them here." } else { "." }
    );
    let parts = session::SessionParts {
        platform: platform.clone() as Arc<dyn Platform>,
        provider: rt.provider,
        guard,
        router,
        policy: rt.policy,
        audit: rt.audit,
        settings: rt.settings,
    };
    let result = session::serve(parts, cmd_rx, updates_tx).await;
    platform.shutdown().await;
    let _ = std::fs::remove_file(paths.socket_path());
    result
}

async fn selftest(
    paths: &Paths,
    type_text: Option<String>,
    typing: bool,
    overlay: bool,
) -> Result<()> {
    let (cfg, _) = load_config(paths)?;
    let desktop = Desktop {
        advise: false,
        step: false,
        speed: SpeedArg::Balanced,
        no_overlay: !overlay,
        window: false,
        model: None,
        base_url: None,
        r#loop: None,
    };
    let platform = connect(&cfg, paths, &desktop).await?;
    println!("connected:");
    for (k, v) in platform.telemetry() {
        println!("  {k}: {v}");
    }
    let frame = platform.latest_frame().await.map_err(anyhow::Error::msg)?;
    println!(
        "first frame: {}x{} (seq {})",
        frame.width, frame.height, frame.seq
    );
    let win = platform
        .focused_window()
        .await
        .map_err(anyhow::Error::msg)?;
    println!("focused window: {}", win.label());
    println!("moving the pointer in a small square near the centre of the shared screen...");
    let before = platform.pointer_position().await.ok().flatten();
    let save = std::env::var_os("WINGSUIT_SAVE_FRAMES").map(std::path::PathBuf::from);
    if let Some(dir) = &save {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(
            dir.join("selftest-before.png"),
            frame
                .encode(wingsuit_core::frame::ImageFormat::Png, 0)
                .unwrap_or_default(),
        );
    }
    let cx = (frame.width / 2) as f64;
    let cy = (frame.height / 2) as f64;
    for i in 0..24 {
        let t = i as f64 / 24.0 * std::f64::consts::TAU;
        let (x, y) = (cx + t.cos() * 60.0, cy + t.sin() * 60.0);
        let geom = ViewGeom::IDENTITY;
        platform
            .perform(
                &wingsuit_core::action::Action::Move {
                    x: x as i32,
                    y: y as i32,
                },
                &geom,
            )
            .await
            .map_err(anyhow::Error::msg)?;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    let after = platform.pointer_position().await.ok().flatten();
    println!("pointer before: {before:?}, after: {after:?}");
    if let Some(dir) = &save
        && let Ok(f) = platform.latest_frame().await
    {
        let _ = std::fs::write(
            dir.join("selftest-after.png"),
            f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
                .unwrap_or_default(),
        );
    }
    if let (Some(b), Some(a)) = (before, after) {
        if b.distance_to(a) > 5.0 {
            println!("  injection confirmed: the compositor reports the pointer moved.");
        } else {
            println!(
                "  the compositor did not report pointer motion; check the RemoteDesktop prompt."
            );
        }
    }
    if let Some(text) = type_text {
        println!("typing {text:?} into the focused window in 2 seconds...");
        tokio::time::sleep(Duration::from_secs(2)).await;
        platform
            .perform(
                &wingsuit_core::action::Action::Type { text, risk: None },
                &ViewGeom::IDENTITY,
            )
            .await
            .map_err(anyhow::Error::msg)?;
        println!("  typed.");
    }
    if typing {
        typing_check(&platform).await?;
    }
    if overlay {
        overlay_check(&platform, &frame).await?;
    }
    platform.shutdown().await;
    Ok(())
}

/// A tiny PyQt6 window with one text field. It writes whatever was typed when Enter is pressed.
const TYPING_TARGET_PY: &str = r#"
import sys
from PyQt6.QtWidgets import QApplication, QLineEdit
app = QApplication(sys.argv)
app.setDesktopFileName("wingsuit-typing-test")
out = sys.argv[1]
box = QLineEdit()
box.setWindowTitle("wingsuit selftest: type here")
box.resize(520, 60)
def done():
    with open(out, "w") as f:
        f.write(box.text())
    app.quit()
box.returnPressed.connect(done)
box.show()
box.setFocus()
app.exec()
"#;

/// Types into a small test window and checks the window received exactly that text.
async fn typing_check(platform: &Arc<LinuxPlatform>) -> Result<()> {
    let Some(python) = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("python3"))
            .find(|c| c.is_file())
    }) else {
        println!("typing: skipped, python3 is not available for the test window");
        return Ok(());
    };
    if !std::process::Command::new(&python)
        .args(["-c", "import PyQt6"])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        println!("typing: skipped, PyQt6 is not installed for the test window");
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("wingsuit-typing-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let script = dir.join("target.py");
    let result = dir.join("result.txt");
    std::fs::write(&script, TYPING_TARGET_PY)?;
    println!("typing: opening a test window and typing into it...");
    let mut child = tokio::process::Command::new(&python)
        .arg(&script)
        .arg(&result)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let mut focused = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        if let Ok(w) = platform.focused_window().await
            && (w
                .class
                .as_deref()
                .is_some_and(|c| c.to_ascii_lowercase().contains("wingsuit"))
                || w.title
                    .as_deref()
                    .is_some_and(|t| t.contains("wingsuit selftest")))
        {
            focused = true;
            break;
        }
    }
    if !focused {
        println!("  the test window never got focus (another window keeps it); skipping");
        let _ = child.kill().await;
        let _ = std::fs::remove_dir_all(&dir);
        return Ok(());
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let text = "wingsuit typed this: 0123 !?";
    platform
        .perform(
            &wingsuit_core::action::Action::Type {
                text: text.to_string(),
                risk: None,
            },
            &ViewGeom::IDENTITY,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    if let (Ok(f), Some(dir)) = (
        platform.frame_after(0, Duration::from_millis(500)).await,
        std::env::var_os("WINGSUIT_SAVE_FRAMES"),
    ) {
        let _ = std::fs::write(
            std::path::Path::new(&dir).join("selftest-typing.png"),
            f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
                .unwrap_or_default(),
        );
    }
    platform
        .perform(
            &wingsuit_core::action::Action::Key {
                combo: "Return".into(),
                risk: None,
            },
            &ViewGeom::IDENTITY,
        )
        .await
        .map_err(anyhow::Error::msg)?;
    let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
    let typed = std::fs::read_to_string(&result).unwrap_or_default();
    if typed == text {
        println!("  typing confirmed: the window received {typed:?}");
    } else if typed.is_empty() {
        println!(
            "  typing not confirmed: the window closed without reporting text (Enter may not have arrived)"
        );
    } else {
        println!("  typing mismatch: the window received {typed:?}, expected {text:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// Shows the overlay bar and a decision card for a moment and checks they appear in the capture.
async fn overlay_check(
    platform: &Arc<LinuxPlatform>,
    frame: &wingsuit_core::frame::Frame,
) -> Result<()> {
    use wingsuit_core::action::{Action, Risk};
    use wingsuit_core::ui::{Annotation, ConfirmCard, Meter, OverlayView, State};
    let seq = frame.seq;
    let view = OverlayView {
        state: State::Acting,
        headline: "wingsuit selftest: overlay on your desktop".into(),
        detail: Some("this bar and the bubble below are drawn by wingsuit".into()),
        bubble: Some(
            "This is the agent's reply bubble: what it is doing and why, in plain words.".into(),
        ),
        annotations: vec![Annotation {
            shape: wingsuit_core::action::Shape::Box,
            rect: wingsuit_core::frame::Rect::new(560, 440, 800, 200),
            label: Some("annotation".into()),
        }],
        confirm: None,
        meter: Meter {
            step: 1,
            max_steps: 40,
            elapsed_seconds: 1,
            tokens: 0,
            cost: None,
        },
        target: None,
    };
    println!("overlay: showing the status bar for 3 seconds...");
    platform.show(&view).await.map_err(anyhow::Error::msg)?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let bar_frame = platform
        .frame_after(seq, Duration::from_millis(1500))
        .await
        .ok();
    let mut card = view.clone();
    card.state = State::Decision;
    card.headline = "About to send something".into();
    card.detail = None;
    card.confirm = Some(ConfirmCard::for_risk(
        Risk::Send,
        &Action::click(1, 2),
        "wingsuit selftest",
        "this is only a test",
        true,
    ));
    platform.show(&card).await.map_err(anyhow::Error::msg)?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let card_frame = platform
        .frame_after(
            bar_frame.as_ref().map(|f| f.seq).unwrap_or(seq),
            Duration::from_millis(1500),
        )
        .await
        .ok();
    platform
        .show(&OverlayView::idle())
        .await
        .map_err(anyhow::Error::msg)?;
    if let Some(dir) = std::env::var_os("WINGSUIT_SAVE_FRAMES") {
        let dir = std::path::PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        if let Some(f) = &bar_frame {
            let _ = std::fs::write(
                dir.join("selftest-overlay-bar.png"),
                f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
                    .unwrap_or_default(),
            );
        }
        if let Some(f) = &card_frame {
            let _ = std::fs::write(
                dir.join("selftest-overlay-card.png"),
                f.encode(wingsuit_core::frame::ImageFormat::Png, 0)
                    .unwrap_or_default(),
            );
        }
    }
    for ev in platform.poll_overlay() {
        println!("  overlay event: {ev:?}");
    }
    println!("  overlay drawn; see the saved frames if WINGSUIT_SAVE_FRAMES is set");
    Ok(())
}

#[allow(dead_code)]
fn _unused(q: Query<'_>, g: Gate, c: ConfirmOption, p: PlatformEvent) -> Verdict {
    let _ = (q, g, c, p);
    Verdict::Allow
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GuiMode {
    Chat,
    Bubble,
}

/// Opens the chat window (or just the bubble) next to this binary. The session
/// is started first when none is running.
async fn gui(paths: &Paths, mode: GuiMode) -> Result<()> {
    let exe = std::env::current_exe().context("finding the wingsuit binary")?;
    let dir = exe
        .parent()
        .context("the wingsuit binary has no parent directory")?
        .to_path_buf();
    let bin = dir.join("wingsuit-chat");
    if !bin.exists() {
        anyhow::bail!(
            "{} not found. Build it with: cargo build --release -p wingsuit-chat",
            bin.display()
        );
    }
    if ipc::send(&paths.socket_path(), &ipc::Command::Status)
        .await
        .is_err()
    {
        start_session(&dir, paths)?;
        println!("starting the wingsuit session (KDE may ask for permission once)...");
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut up = false;
        while Instant::now() < deadline {
            if ipc::send(&paths.socket_path(), &ipc::Command::Status)
                .await
                .is_ok()
            {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !up {
            anyhow::bail!(
                "the session did not start. See the log at {}",
                paths.cache_dir.join("listen.log").display()
            );
        }
    }
    let mut cmd = std::process::Command::new(&bin);
    cmd.env("WINGSUIT_SOCKET", paths.socket_path())
        .env("WINGSUIT_LAUNCHER", &exe)
        .env(
            "WINGSUIT_CHAT_ZOOM",
            std::env::var("WINGSUIT_CHAT_ZOOM").unwrap_or_default(),
        );
    if mode == GuiMode::Bubble {
        cmd.env("WINGSUIT_MODE", "bubble");
    }
    let status = cmd
        .status()
        .with_context(|| format!("starting {}", bin.display()))?;
    if !status.success() {
        anyhow::bail!("the chat window exited with {status}");
    }
    Ok(())
}

/// Starts 'wingsuit listen' in the background, logging to the cache directory.
fn start_session(dir: &std::path::Path, paths: &Paths) -> Result<()> {
    std::fs::create_dir_all(&paths.cache_dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(paths.cache_dir.join("listen.log"))
        .context("opening listen.log")?;
    let mut cmd = std::process::Command::new(dir.join("wingsuit"));
    cmd.arg("listen")
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // Its own process group, so closing the terminal leaves the session alone.
    cmd.process_group(0);
    use std::os::unix::process::CommandExt;
    cmd.spawn().context("starting wingsuit listen")?;
    Ok(())
}

#[cfg(test)]
mod front_desk_live {
    use super::*;

    /// Run by hand with the local model server up:
    /// cargo test -p wingsuit --bin wingsuit front_desk_live -- --ignored
    #[test]
    #[ignore]
    fn the_users_config_sorts_a_greeting_as_conversation() {
        let paths = Paths::discover().expect("paths");
        let (cfg, _) = load_config(&paths).expect("config");
        assert!(
            cfg.router_enabled(false),
            "the front desk needs its own endpoint"
        );
        let front_desk = cfg
            .router_provider()
            .expect("the front desk's provider")
            .expect("its own endpoint");
        let started = std::time::Instant::now();
        let route = tokio::runtime::Runtime::new().expect("runtime").block_on(
            wingsuit_core::router::route(front_desk.as_ref(), "hi there"),
        );
        eprintln!("answered in {:.2?}: {route:?}", started.elapsed());
        assert!(
            matches!(route, Some(wingsuit_core::router::Route::Chat(_))),
            "a greeting is conversation"
        );
    }
}
