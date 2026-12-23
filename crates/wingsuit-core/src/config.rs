//! User configuration and where wingsuit keeps its files. Everything has a
//! safe default; an empty file is a valid configuration.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::agent::LoopMode;
use crate::audit::ScreenshotPolicy;
use crate::frame::ImageFormat;
use crate::policy::{
    AppsConfig, AudioConfig, Gates, GuardMode, Limits, ManagedPolicy, Mode, Policy,
    ProvidersConfig, Scope, Speed,
};
use crate::provider::{self, ChatProvider, HttpOptions, Pricing};
use crate::ui::OverlayPrefs;

/// Which wire protocol the model endpoint speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    #[serde(rename = "openai")]
    OpenAi,
    Anthropic,
    Gemini,
    Ollama,
}

impl ProviderKind {
    pub fn default_base_url(self) -> &'static str {
        match self {
            ProviderKind::OpenAi => "https://api.openai.com/v1",
            ProviderKind::Anthropic => "https://api.anthropic.com",
            ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            ProviderKind::Ollama => "http://localhost:11434",
        }
    }
}

/// The model that drives the agent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: String,
    pub base_url: Option<String>,
    /// Plain key in the file. Prefer 'api_key_env' or 'api_key_cmd'.
    pub api_key: Option<String>,
    /// Environment variable that holds the key.
    pub api_key_env: String,
    /// Command that prints the key, for password managers: ["pass", "show", "openai/key"].
    pub api_key_cmd: Option<Vec<String>>,
    pub max_tokens: u32,
    pub temperature: Option<f64>,
    /// Set false for endpoints that reject a temperature field.
    pub send_temperature: bool,
    /// "max_tokens" or "max_completion_tokens", depending on the endpoint.
    pub max_tokens_field: String,
    /// Use the endpoint's JSON mode when it has one.
    pub json_mode: bool,
    /// Extra request fields for this endpoint, merged into every request.
    /// For Z.ai and other GLM endpoints: [provider.extra_body.thinking] type = "disabled"
    /// keeps every step quick; "enabled" makes the model reason first.
    pub extra_body: Option<toml::Value>,
    pub timeout_seconds: u64,
    /// Optional, only for the cost display. USD per million tokens.
    pub price_per_mtok_in: Option<f64>,
    pub price_per_mtok_out: Option<f64>,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            kind: ProviderKind::OpenAi,
            model: String::new(),
            base_url: None,
            api_key: None,
            api_key_env: "WINGSUIT_API_KEY".into(),
            api_key_cmd: None,
            max_tokens: 2048,
            temperature: Some(0.2),
            send_temperature: true,
            max_tokens_field: "max_tokens".into(),
            json_mode: false,
            extra_body: None,
            timeout_seconds: 180,
            price_per_mtok_in: None,
            price_per_mtok_out: None,
        }
    }
}

/// A smaller, cheaper model for the guard. Falls back to the main provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct GuardProvider {
    pub kind: Option<ProviderKind>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    pub api_key_env: Option<String>,
    /// A command that prints the reviewer's key, for when it is not the main
    /// provider's key.
    pub api_key_cmd: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct GuardConfig {
    /// A separate model for reviews. Absent means "use the main provider".
    pub provider: Option<GuardProvider>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AgentSettings {
    pub mode: Mode,
    pub step_mode: bool,
    pub speed: Speed,
    pub guard: GuardMode,
    /// How many earlier screenshots stay in the conversation.
    pub history_images: usize,
    /// "stream": a short plan per model call, reviewed once, run back to back
    /// while you can steer it. "turn": one look and one call per step.
    pub r#loop: LoopMode,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            mode: Mode::Assist,
            step_mode: false,
            speed: Speed::Balanced,
            guard: GuardMode::OnRisk,
            history_images: 4,
            r#loop: LoopMode::Stream,
        }
    }
}

/// Patterns masked in the audit trail and never shown on the overlay.
/// What the audit trail blanks out by default: every shape of secret the
/// built-in rule check knows ([crate::guard::SECRET_PATTERNS]).
pub fn default_redact_patterns() -> Vec<String> {
    crate::guard::SECRET_PATTERNS
        .iter()
        .map(|(_, pattern)| pattern.to_string())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PrivacyConfig {
    pub scope: Scope,
    /// Blank other windows before the frame leaves the machine, when the platform knows where they are.
    pub mask_other_windows: bool,
    pub redact_patterns: Vec<String>,
}

impl Default for PrivacyConfig {
    fn default() -> Self {
        Self {
            scope: Scope::ActiveWindow,
            mask_other_windows: true,
            redact_patterns: default_redact_patterns(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CaptureSource {
    #[default]
    Monitor,
    Window,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptureConfig {
    pub source: CaptureSource,
    /// Longest side sent to the model, in pixels.
    pub max_width: u32,
    pub format: ImageFormat,
    pub quality: u8,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            source: CaptureSource::Monitor,
            max_width: 1280,
            format: ImageFormat::Jpeg,
            quality: 82,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AuditConfig {
    pub enabled: bool,
    pub screenshots: ScreenshotPolicy,
    pub redact_secrets: bool,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            screenshots: ScreenshotPolicy::None,
            redact_secrets: true,
        }
    }
}

/// The whole configuration file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[derive(Default)]
pub struct Config {
    pub provider: ProviderConfig,
    pub guard: GuardConfig,
    pub agent: AgentSettings,
    pub limits: Limits,
    pub gates: Gates,
    pub apps: AppsConfig,
    pub providers: ProvidersConfig,
    pub privacy: PrivacyConfig,
    pub audio: AudioConfig,
    pub overlay: OverlayPrefs,
    pub capture: CaptureConfig,
    pub audit: AuditConfig,
    pub router: RouterConfig,
    pub local: LocalConfig,
}

/// The front desk that sorts messages into tasks and conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct RouterConfig {
    /// Off when false. On by default whenever the front desk has somewhere to
    /// run: an endpoint of its own, or a reviewer on this machine.
    pub enabled: Option<bool>,
    /// An OpenAI-compatible endpoint on this machine for the front desk on its
    /// own, such as "http://127.0.0.1:8077/v1", while the reviewer stays on
    /// its cloud. Leave it out to use the reviewer's provider when that runs
    /// on this machine. Every message you type goes through the front desk,
    /// so it may only be local.
    pub endpoint: Option<String>,
    /// The model name that endpoint expects. Defaults to "local".
    pub model: Option<String>,
}

/// The local model server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocalConfig {
    /// A command that starts the server when its endpoint is down. The session
    /// waits for it before it connects to the desktop.
    pub serve_cmd: Option<Vec<String>>,
    /// How long to wait for the server to listen.
    pub startup_seconds: u64,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            serve_cmd: None,
            startup_seconds: 180,
        }
    }
}

impl Config {
    /// Whether the front desk sorts messages, given where the reviewer runs.
    pub fn router_enabled(&self, reviewer_is_local: bool) -> bool {
        if !self.router.enabled.unwrap_or(true) {
            return false;
        }
        self.router.endpoint.is_some() || reviewer_is_local
    }

    /// The front desk's own provider, when it has an endpoint. `None` means it
    /// shares the reviewer's.
    pub fn router_provider(&self) -> Result<Option<Arc<dyn ChatProvider>>, String> {
        let Some(endpoint) = &self.router.endpoint else {
            return Ok(None);
        };
        if !provider::is_local_endpoint(endpoint) {
            return Err(format!(
                "router.endpoint is {endpoint}, which is not on this machine. The front desk reads every message you type, and only a local model answers fast enough to be worth it"
            ));
        }
        let model = self
            .router
            .model
            .clone()
            .unwrap_or_else(|| "local".to_string());
        let mut opts = self.http_options();
        opts.json_mode = false;
        opts.pricing = None;
        opts.extra_body = None;
        Ok(Some(Arc::new(provider::OpenAiCompat::new(
            endpoint, None, &model, opts,
        )?)))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| format!("config file: {e}"))
    }

    pub fn load(path: &Path) -> Result<Option<Config>, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text).map(Some),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn write_default(path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, EXAMPLE_CONFIG)
    }

    /// The effective policy, tightened by the managed file when present.
    pub fn policy(&self) -> Result<(Policy, Option<ManagedPolicy>), String> {
        let managed = ManagedPolicy::discover()?;
        let user = Policy::from_parts(
            self.agent.mode,
            self.gates.clone(),
            self.apps.clone(),
            self.providers.clone(),
            self.audio.clone(),
            self.limits.clone(),
            self.agent.guard,
            self.agent.step_mode,
            self.agent.speed,
            None,
        )?;
        let from = managed.as_ref().and_then(|m| m.source_path.clone());
        let mut policy = Policy::resolve(user, managed)?;
        policy.managed_from = from;
        Ok((policy, None))
    }

    fn http_options(&self) -> HttpOptions {
        HttpOptions {
            timeout: Duration::from_secs(self.provider.timeout_seconds.clamp(5, 3600)),
            max_tokens_field: self.provider.max_tokens_field.clone(),
            send_temperature: self.provider.send_temperature,
            json_mode: self.provider.json_mode,
            extra_body: self
                .provider
                .extra_body
                .as_ref()
                .and_then(|v| serde_json::to_value(v).ok())
                .and_then(|v| v.as_object().cloned()),
            pricing: self.pricing(),
        }
    }

    fn pricing(&self) -> Option<Pricing> {
        match (
            self.provider.price_per_mtok_in,
            self.provider.price_per_mtok_out,
        ) {
            (Some(i), Some(o)) => Some(Pricing {
                input_per_mtok: i,
                output_per_mtok: o,
            }),
            _ => None,
        }
    }

    /// Builds the main provider, resolving the API key from the file, the environment or a command.
    pub fn build_provider(&self) -> Result<Arc<dyn ChatProvider>, String> {
        let p = &self.provider;
        if p.model.trim().is_empty() {
            return Err("no model configured: set provider.model in the config file (for example a vision model such as gpt-5.4-mini, claude-sonnet-... or gemini-...)" .into());
        }
        let base_url = p
            .base_url
            .clone()
            .unwrap_or_else(|| p.kind.default_base_url().to_string());
        let key = resolve_api_key(p.api_key.as_deref(), &p.api_key_env, p.api_key_cmd.as_ref())?;
        let local = provider::is_local_endpoint(&base_url);
        if key.is_none() && !local {
            return Err(format!(
                "provider '{}' at {base_url} needs an API key. Set the {} environment variable, provider.api_key_cmd, or provider.api_key.",
                p.kind_label(),
                p.api_key_env
            ));
        }
        let opts = self.http_options();
        let built: Arc<dyn ChatProvider> = match p.kind {
            ProviderKind::OpenAi => {
                Arc::new(provider::OpenAiCompat::new(&base_url, key, &p.model, opts)?)
            }
            ProviderKind::Anthropic => Arc::new(provider::Anthropic::new(
                &base_url,
                key.ok_or("Anthropic needs an API key")?,
                &p.model,
                opts,
            )?),
            ProviderKind::Gemini => Arc::new(provider::Gemini::new(
                &base_url,
                key.ok_or("Gemini needs an API key")?,
                &p.model,
                opts,
            )?),
            ProviderKind::Ollama => Arc::new(provider::Ollama::new(&base_url, &p.model, opts)?),
        };
        Ok(built)
    }

    /// Builds the guard's provider: a separate small model when configured, else the main one.
    pub fn build_guard_provider(
        &self,
        main: Arc<dyn ChatProvider>,
    ) -> Result<Arc<dyn ChatProvider>, String> {
        let Some(g) = &self.guard.provider else {
            return Ok(main);
        };
        let kind = g.kind.unwrap_or(self.provider.kind);
        let model = g
            .model
            .clone()
            .or_else(|| Some(self.provider.model.clone()))
            .unwrap_or_default();
        if model.is_empty() {
            return Ok(main);
        }
        let base_url = g
            .base_url
            .clone()
            .unwrap_or_else(|| kind.default_base_url().to_string());
        // The main provider's key is for the main provider's host. It is used
        // for the reviewer only when both talk to that same host.
        let main_url = self
            .provider
            .base_url
            .clone()
            .unwrap_or_else(|| self.provider.kind.default_base_url().to_string());
        let same_host = match (provider::host_of(&base_url), provider::host_of(&main_url)) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(&b),
            _ => false,
        };
        let (env, cmd) = match (&g.api_key_env, &g.api_key_cmd) {
            // Whatever the reviewer configures itself, wherever it points.
            (env, cmd) if env.is_some() || cmd.is_some() => {
                (env.clone().unwrap_or_default(), cmd.clone())
            }
            _ if same_host => (
                self.provider.api_key_env.clone(),
                self.provider.api_key_cmd.clone(),
            ),
            _ => {
                return Err(format!(
                    "guard.provider talks to {base_url}, which is not the main provider's host, so it needs its own api_key_env or api_key_cmd (the main key stays with the main host)"
                ));
            }
        };
        let key = resolve_api_key(None, &env, cmd.as_ref())?;
        let mut opts = self.http_options();
        opts.json_mode = false;
        opts.pricing = None;
        // A reviewer does not need to deliberate; it must be fast.
        opts.extra_body = Some(
            serde_json::json!({ "thinking": { "type": "disabled" } })
                .as_object()
                .cloned()
                .expect("object"),
        );
        let built: Arc<dyn ChatProvider> = match kind {
            ProviderKind::OpenAi => {
                Arc::new(provider::OpenAiCompat::new(&base_url, key, &model, opts)?)
            }
            ProviderKind::Anthropic => Arc::new(provider::Anthropic::new(
                &base_url,
                key.ok_or("Anthropic needs an API key")?,
                &model,
                opts,
            )?),
            ProviderKind::Gemini => Arc::new(provider::Gemini::new(
                &base_url,
                key.ok_or("Gemini needs an API key")?,
                &model,
                opts,
            )?),
            ProviderKind::Ollama => Arc::new(provider::Ollama::new(&base_url, &model, opts)?),
        };
        Ok(built)
    }

    pub fn redact_rules(&self) -> Result<Vec<Regex>, String> {
        let patterns: &[String] = if self.audit.redact_secrets {
            &self.privacy.redact_patterns
        } else {
            &[]
        };
        patterns
            .iter()
            .map(|p| Regex::new(p).map_err(|e| format!("bad redact pattern {p:?}: {e}")))
            .collect()
    }
}

impl ProviderConfig {
    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            ProviderKind::OpenAi => "openai",
            ProviderKind::Anthropic => "anthropic",
            ProviderKind::Gemini => "gemini",
            ProviderKind::Ollama => "ollama",
        }
    }
}

/// Key resolution order: file, environment, command.
/// Replaces a leading "~" with the home directory.
fn expand_tilde(arg: &str) -> String {
    match arg.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{}{}", std::env::var("HOME").unwrap_or_default(), rest)
        }
        _ => arg.to_string(),
    }
}

fn resolve_api_key(
    from_file: Option<&str>,
    env_name: &str,
    cmd: Option<&Vec<String>>,
) -> Result<Option<String>, String> {
    if let Some(k) = from_file.filter(|k| !k.trim().is_empty()) {
        tracing::warn!(
            "API key read from the config file in plain text; prefer {env_name} or provider.api_key_cmd"
        );
        return Ok(Some(k.trim().to_string()));
    }
    if let Ok(k) = std::env::var(env_name)
        && !k.trim().is_empty()
    {
        return Ok(Some(k.trim().to_string()));
    }
    if let Some(argv) = cmd {
        if argv.is_empty() {
            return Err("provider.api_key_cmd is empty".into());
        }
        // No shell expands "~" here, so it is done by hand.
        let program = expand_tilde(&argv[0]);
        let args: Vec<String> = argv[1..].iter().map(|a| expand_tilde(a)).collect();
        let output = Command::new(&program)
            .args(&args)
            .output()
            .map_err(|e| format!("could not run api_key_cmd {}: {e}", argv[0]))?;
        if !output.status.success() {
            return Err(format!(
                "api_key_cmd {} failed: {}",
                argv[0],
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        let key = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if key.is_empty() {
            return Err(format!("api_key_cmd {} printed nothing", argv[0]));
        }
        return Ok(Some(key));
    }
    Ok(None)
}

/// Where wingsuit keeps its files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub state_dir: PathBuf,
    pub cache_dir: PathBuf,
}

impl Paths {
    pub fn discover() -> Result<Paths, String> {
        let dirs = directories::ProjectDirs::from("dev", "wingsuit", "wingsuit")
            .ok_or("cannot find the user's config and state directories on this system")?;
        Ok(Paths {
            config_dir: dirs.config_dir().to_path_buf(),
            state_dir: dirs
                .state_dir()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| dirs.data_local_dir().join("state")),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn audit_dir(&self) -> PathBuf {
        self.state_dir.join("audit")
    }

    pub fn socket_path(&self) -> PathBuf {
        match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
            Some(base) => PathBuf::from(base).join("wingsuit.sock"),
            // /tmp is world-writable: without a runtime directory the socket
            // goes into a directory only this user can enter.
            None => self.state_dir.join("run").join("wingsuit.sock"),
        }
    }
}

/// The documented default configuration, written by 'wingsuit config init'.
pub const EXAMPLE_CONFIG: &str = r##"# wingsuit configuration. Every key is optional; these are the defaults.
# Docs: see README.md. Check with: wingsuit config check

[provider]
# openai (any OpenAI-compatible endpoint), anthropic, gemini or ollama.
kind = "openai"
# A vision model. Examples: gpt-5.4-mini, claude-sonnet-4-6, gemini-3-flash, qwen2.5vl:7b (Ollama).
model = ""
# Defaults per kind. Point it at OpenRouter, LM Studio, llama.cpp or vLLM if you like:
# base_url = "https://openrouter.ai/api/v1"
# The key comes from the environment (WINGSUIT_API_KEY) or from a command:
# api_key_cmd = ["pass", "show", "openai/api-key"]
api_key_env = "WINGSUIT_API_KEY"
max_tokens = 2048
temperature = 0.2
# Some endpoints want "max_completion_tokens" instead of "max_tokens".
max_tokens_field = "max_tokens"
# Cost display only, USD per million tokens. Leave out to show tokens alone.
# price_per_mtok_in = 0.25
# price_per_mtok_out = 2.0
# Extra request fields for your endpoint. Example for Z.ai (GLM) models, where
# thinking slows every step down; most people want it off:
# [provider.extra_body.thinking]
# type = "disabled"

[guard]
# A smaller model reviews steps. Leave [guard] out to reuse the main provider.
# [guard.provider]
# kind = "openai"
# model = "gpt-5.4-nano"

[agent]
# "off", "advise" (explain and annotate only) or "assist" (act behind the gates).
mode = "assist"
# "stream": the model answers with a short plan of up to 8 actions, reviewed once and run back to back while you can steer it. "turn": one look and one model call per step, the loop wingsuit had first, and the fallback.
loop = "stream"
# Confirm every step before it runs.
step_mode = false
# "deliberate", "balanced" or "fast": how quickly input is injected.
speed = "balanced"
# "off", "on-risk" or "always": when a second model reviews a step.
guard = "on-risk"
# Screenshots kept in the conversation.
history_images = 4

[limits]
max_steps = 40
# Injected inputs per task. One plan of the stream loop holds up to 8 actions.
max_actions = 120
max_seconds = 900
# Stop and ask once the task has cost this much (needs prices above). null disables.
max_cost_usd = 5.0
max_actions_per_minute = 90

# What must happen before each risk class runs: "auto", "confirm" or "deny".
[gates]
navigate = "auto"
edit = "auto"
send = "confirm"
purchase = "confirm"
delete = "confirm"
credentials = "deny"
system = "confirm"

# App patterns use '*' and '?' and match the app id, window class or title.
[apps]
allow = ["*"]
deny = ["1password*", "bitwarden*", "org.bitwarden.*", "keepassxc*", "org.keepassxc.*", "kwallet*", "enpass*", "protonpass*", "proton pass*", "gnome-keyring*", "secrets*", "org.gnome.Secrets*"]
# Refuse to act when the focused app cannot be identified.
require_identity = false

[providers]
# Set false to keep every frame on this machine (only localhost endpoints then work).
allow_cloud = true
# When not empty, only these hosts may receive frames.
allowed_hosts = []

[privacy]
# "active-window" sends only the focused window; "output" sends the whole screen.
scope = "active-window"
# Blank every other window before a frame leaves the machine.
mask_other_windows = true

[audio]
# Keep the microphone open without the push-to-talk key.
open_mic = false
# Let any voice start tasks. Keep false: audio alone never authorizes work.
audio_can_authorize = false
# Let a voiceprint-verified speaker start tasks without confirming on screen.
trust_verified_voice = false

[router]
# The front desk reads each message first: a task goes to the agent, and
# conversation ("hi", "thanks") is answered on the spot, with no screenshot and
# no cloud call. It runs on the reviewer's provider when that is on this
# machine, or on an endpoint of its own while the reviewer stays on the cloud.
# endpoint = "http://127.0.0.1:8077/v1"
# model = "local"
# Set false to send every message to the agent.
# enabled = true

[local]
# A command that starts the local model server when its endpoint is down. The
# session waits for it before it connects to the desktop. Leave it out to start
# the server yourself.
# serve_cmd = ["/home/you/wingsuit/local/serve.sh"]
# startup_seconds = 180

[overlay]
# "dark" is midnight, the same near-black navy and blue on every desktop;
# "auto" follows the desktop's light or dark scheme; or "light".
theme = "dark"
# "blue" is Rune's blue; "auto" takes the desktop theme's accent.
accent = "blue"
# Surface opacity. Raised automatically when text contrast needs it.
opacity = 0.92
# Font family; empty picks a sensible installed one.
font = ""
font_size = 18

[capture]
# "monitor" or "window".
source = "monitor"
# Longest side sent to the model, in pixels.
max_width = 1280
format = "jpeg"
quality = 82

[audit]
enabled = true
# "none", "on-confirm" or "always": keep local screenshots of what the model saw.
screenshots = "none"
redact_secrets = true
"##;

#[cfg(test)]
mod tests {
    #[test]
    fn the_front_desk_runs_on_its_own_endpoint_only_when_that_is_local() {
        let base = "[provider]\nkind = \"openai\"\nmodel = \"m\"\nbase_url = \"https://main.example.com/v1\"\napi_key_env = \"WINGSUIT_TEST_KEY_UNSET\"\n";
        let cfg = Config::parse(&format!(
            "{base}[router]\nendpoint = \"http://127.0.0.1:8077/v1\"\n"
        ))
        .expect("config");
        assert!(
            cfg.router_enabled(false),
            "an endpoint of its own is enough"
        );
        assert!(cfg.router_provider().expect("provider").is_some());
        let cfg = Config::parse(&format!(
            "{base}[router]\nendpoint = \"https://example.com/v1\"\n"
        ))
        .expect("config");
        assert!(
            cfg.router_provider().is_err(),
            "every message you type would leave the machine"
        );
        let cfg = Config::parse(&format!(
            "{base}[router]\nenabled = false\nendpoint = \"http://127.0.0.1:8077/v1\"\n"
        ))
        .expect("config");
        assert!(!cfg.router_enabled(false), "off means off");
        let cfg = Config::parse(base).expect("config");
        assert!(!cfg.router_enabled(false), "nothing local, no front desk");
        assert!(
            cfg.router_enabled(true),
            "a local reviewer doubles as the front desk"
        );
    }

    #[test]
    fn a_leading_tilde_in_the_key_command_is_expanded_by_hand() {
        let home = std::env::var("HOME").unwrap_or_default();
        assert!(!home.is_empty(), "the tests need a HOME");
        assert_eq!(expand_tilde("~/x"), format!("{home}/x"));
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~nobody/file"), "~nobody/file");
        assert_eq!(expand_tilde("/usr/bin/cat"), "/usr/bin/cat");
        // The command runs with the tilde expanded: echo prints the path back.
        let cfg = Config::parse(
            "[provider]\nkind = \"openai\"\nmodel = \"m\"\nbase_url = \"https://main.example.com/v1\"\napi_key_cmd = [\"echo\", \"~/wingsuit-key\"]\n",
        )
        .unwrap();
        let key = resolve_api_key(
            None,
            "WINGSUIT_UNSET_ENV_VAR",
            cfg.provider.api_key_cmd.as_ref(),
        )
        .unwrap();
        assert_eq!(
            key.as_deref(),
            Some(format!("{home}/wingsuit-key").as_str())
        );
    }

    /// build_guard_provider, without needing its result to be Debug.
    fn guard_for_other_host(cfg: &Config) -> Result<(), String> {
        let main = cfg.build_provider()?;
        cfg.build_guard_provider(main).map(|_| ())
    }

    #[test]
    fn the_main_key_is_not_sent_to_the_reviewers_other_host() {
        let main = r#"
[provider]
kind = "openai"
model = "m"
base_url = "https://main.example.com/v1"
api_key_cmd = ["echo", "sk-main-for-main-host"]
"#;
        let reviewer = |extra: &str| {
            format!("{main}\n[guard.provider]\nkind = \"openai\"\nmodel = \"g\"\n{extra}")
        };
        let other =
            Config::parse(&reviewer("base_url = \"https://other.example.com/v1\"\n")).unwrap();
        let err = match guard_for_other_host(&other) {
            Err(e) => e,
            Ok(()) => panic!("the main key would have been sent to another host"),
        };
        assert!(err.contains("api_key_env"), "{err}");

        let same_host = Config::parse(&reviewer(
            "base_url = \"https://main.example.com/other/path\"\n",
        ))
        .unwrap();
        assert!(
            same_host
                .build_guard_provider(same_host.build_provider().unwrap())
                .is_ok()
        );

        // A command of its own works for any host.
        let own = Config::parse(&reviewer(
            "base_url = \"https://other.example.com/v1\"\napi_key_cmd = [\"echo\", \"sk-reviewer\"]\n",
        ))
        .unwrap();
        assert!(
            own.build_guard_provider(own.build_provider().unwrap())
                .is_ok()
        );
    }

    use super::*;

    #[test]
    fn example_config_parses_to_defaults() {
        let parsed = Config::parse(EXAMPLE_CONFIG).expect("example config is valid");
        let default = Config::default();
        assert_eq!(parsed.agent, default.agent);
        assert_eq!(parsed.gates, default.gates);
        assert_eq!(parsed.limits, default.limits);
        assert_eq!(parsed.capture, default.capture);
        assert_eq!(parsed.audio, default.audio);
        assert_eq!(parsed.overlay, default.overlay);
        assert_eq!(parsed.apps.deny, default.apps.deny);
        assert_eq!(parsed.privacy, default.privacy);
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(Config::parse("[provider]\nmodle = \"x\"\n").is_err());
        assert!(Config::parse("").unwrap() == Config::default());
    }

    #[test]
    fn policy_reflects_config() {
        let mut cfg = Config::default();
        cfg.agent.mode = Mode::Advise;
        let (policy, _) = cfg.policy().unwrap();
        assert_eq!(policy.mode, Mode::Advise);
        cfg.agent.guard = GuardMode::Always;
        let (policy, _) = cfg.policy().unwrap();
        assert_eq!(policy.guard, GuardMode::Always);
    }

    #[test]
    fn the_loop_is_stream_unless_the_config_says_turn() {
        assert_eq!(Config::default().agent.r#loop, LoopMode::Stream);
        let cfg = Config::parse("[agent]\nloop = \"turn\"\n").unwrap();
        assert_eq!(cfg.agent.r#loop, LoopMode::Turn);
        assert!(Config::parse("[agent]\nloop = \"fast\"\n").is_err());
        // A file from before the switch existed still parses.
        let cfg = Config::parse("[agent]\nspeed = \"fast\"\n").unwrap();
        assert_eq!(cfg.agent.r#loop, LoopMode::Stream);
    }

    fn build_err(cfg: &Config) -> String {
        match cfg.build_provider() {
            Err(e) => e,
            Ok(_) => panic!("expected the provider to be rejected"),
        }
    }

    #[test]
    fn provider_needs_a_model_and_cloud_needs_a_key() {
        let mut cfg = Config::default();
        assert!(build_err(&cfg).contains("provider.model"));
        cfg.provider.model = "some-vision-model".into();
        cfg.provider.base_url = Some("http://localhost:11434/v1".into());
        assert!(cfg.build_provider().is_ok(), "local endpoints need no key");
        cfg.provider.base_url = Some("https://api.openai.com/v1".into());
        let err = build_err(&cfg);
        assert!(err.contains("API key"), "{err}");
    }

    #[test]
    fn redact_rules_compile() {
        assert_eq!(
            Config::default().redact_rules().unwrap().len(),
            crate::guard::SECRET_PATTERNS.len()
        );
        // What the rule check catches, the trail blanks out.
        let rules = Config::default().redact_rules().unwrap();
        for secret in [
            "password = hunter2",
            "sk-abcdefghijklmnopqrstuvwxyz12",
            "-----BEGIN RSA PRIVATE KEY-----",
            "client_secret=abc123",
            "AIzaSyA1234567890abcdefghijklmnopqrstuv",
            "4123 4567 8901 2345",
        ] {
            assert!(rules.iter().any(|r| r.is_match(secret)), "{secret}");
        }
    }
}
