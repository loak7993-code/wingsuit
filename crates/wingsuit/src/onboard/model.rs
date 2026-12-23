//! The model that looks and decides: which providers the wizard offers,
//! where the key lives, and how the settings are pointed at both.

use std::borrow::Cow;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::{terminal::Terminal, xdg};
use wingsuit_core::config::{self, Config, EXAMPLE_CONFIG, Paths, ProviderConfig, ProviderKind};

/// A place a model comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provider {
    pub name: &'static str,
    pub kind: ProviderKind,
    /// The model to use unless the user names another.
    pub model: Cow<'static, str>,
    pub base_url: Cow<'static, str>,
    /// False only for a model on this machine.
    pub key: bool,
    /// The endpoint takes GLM's thinking switch, and every answer is quicker
    /// with it off.
    pub thinking_off: bool,
}

/// The list the wizard shows, in order. The first one is the default, as in
/// the README's example.
pub const PROVIDERS: [Provider; 6] = [
    Provider {
        name: "Z.ai GLM",
        kind: ProviderKind::OpenAi,
        model: Cow::Borrowed("glm-5.3-flash"),
        base_url: Cow::Borrowed("https://api.z.ai/api/coding/paas/v4"),
        key: true,
        thinking_off: true,
    },
    Provider {
        name: "OpenAI",
        kind: ProviderKind::OpenAi,
        model: Cow::Borrowed("gpt-5.4-mini"),
        base_url: Cow::Borrowed("https://api.openai.com/v1"),
        key: true,
        thinking_off: false,
    },
    Provider {
        name: "Anthropic",
        kind: ProviderKind::Anthropic,
        model: Cow::Borrowed("claude-sonnet-4-6"),
        base_url: Cow::Borrowed("https://api.anthropic.com"),
        key: true,
        thinking_off: false,
    },
    Provider {
        name: "Gemini",
        kind: ProviderKind::Gemini,
        model: Cow::Borrowed("gemini-3-flash"),
        base_url: Cow::Borrowed("https://generativelanguage.googleapis.com/v1beta"),
        key: true,
        thinking_off: false,
    },
    Provider {
        name: "OpenRouter",
        kind: ProviderKind::OpenAi,
        model: Cow::Borrowed("openai/gpt-5.4-mini"),
        base_url: Cow::Borrowed("https://openrouter.ai/api/v1"),
        key: true,
        thinking_off: false,
    },
    Provider {
        name: "Ollama, on this machine",
        kind: ProviderKind::Ollama,
        model: Cow::Borrowed("qwen2.5vl:7b"),
        base_url: Cow::Borrowed("http://localhost:11434"),
        key: false,
        thinking_off: false,
    },
];

/// The number of "another endpoint" in the list.
pub const CUSTOM: usize = PROVIDERS.len() + 1;

/// The name of the key file in the config directory.
pub const KEY_FILE: &str = "api_key";

pub fn key_file(paths: &Paths) -> PathBuf {
    paths.config_dir.join(KEY_FILE)
}

/// Where the key was put, for the settings to point at.
pub fn store_key(path: &Path, key: &str) -> std::io::Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the key is empty",
        ));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Created readable by its owner only from the first byte, and set to
    // exactly that afterwards, so a file that existed wider is narrowed.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(key.as_bytes())?;
    file.write_all(b"\n")?;
    drop(file);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
}

/// The provider the settings already name: its number in the list, 0 for
/// an endpoint of the user's own, None when no endpoint is set yet.
pub fn current(cfg: &Config) -> Option<usize> {
    let base = cfg.provider.base_url.as_deref()?;
    Some(
        PROVIDERS
            .iter()
            .position(|p| p.base_url == base)
            .map_or(0, |i| i + 1),
    )
}

/// An endpoint of the user's own: anything that speaks the OpenAI
/// protocol, such as llama.cpp, LM Studio or vLLM. Checked to be an http or
/// https address; on this machine it needs no key.
pub fn custom(base_url: &str, model: &str) -> Result<Provider, String> {
    let base_url = base_url.trim();
    let parsed = url::Url::parse(base_url).map_err(|_| format!("{base_url:?} is not a URL"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!("{base_url:?} is not an http or https address"));
    }
    Ok(Provider {
        name: "Another endpoint",
        kind: ProviderKind::OpenAi,
        model: Cow::Owned(model.trim().to_string()),
        base_url: Cow::Owned(base_url.to_string()),
        key: !wingsuit_core::provider::is_local_endpoint(base_url),
        thinking_off: false,
    })
}

/// The settings text with the provider filled in. The rest of the file is
/// not touched; when the provider changes, its table goes back to the
/// documented default first so that nothing of the old one lingers.
pub fn configure(
    text: &str,
    current: Option<usize>,
    chosen: usize,
    provider: &Provider,
    model: &str,
    key_cmd: Option<&Path>,
) -> Result<String, String> {
    let mut text = text.to_string();
    if let Some(current) = current
        && current != chosen
    {
        text = config::replace_tables(
            &text,
            "provider",
            config::section_of(EXAMPLE_CONFIG, "provider")
                .ok_or("the example has no [provider]")?,
        )?;
    }
    let label = ProviderConfig {
        kind: provider.kind,
        ..ProviderConfig::default()
    }
    .kind_label();
    let set = |text: &str, key: &str, literal: String| config::set_in_text(text, key, &literal);
    text = set(&text, "provider.kind", config::toml_string(label))?;
    if !provider.base_url.is_empty() {
        text = set(
            &text,
            "provider.base_url",
            config::toml_string(&provider.base_url),
        )?;
    }
    text = set(&text, "provider.model", config::toml_string(model.trim()))?;
    if let Some(path) = key_cmd.filter(|_| provider.key) {
        text = set(
            &text,
            "provider.api_key_cmd",
            config::toml_string_array(&["cat".to_string(), path.display().to_string()]),
        )?;
    }
    if provider.thinking_off {
        text = set(
            &text,
            "provider.extra_body.thinking.type",
            config::toml_string("disabled"),
        )?;
    }
    Ok(text)
}

/// Part 3: the settings file exists, a provider is chosen, the key is
/// stored, and a tiny request proves that the two work together. Returns
/// "model at host" for the checks and the end.
pub async fn setup(term: &Terminal, paths: &Paths, key_path: &Path) -> anyhow::Result<String> {
    let path = paths.config_file();
    let existing = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut text = match &existing {
        Some(text) => text.clone(),
        None => {
            Config::write_default(&path)?;
            term.ok(format!(
                "Wrote {}, every setting explained.",
                xdg::show(&path)
            ));
            EXAMPLE_CONFIG.to_string()
        }
    };
    let cfg = Config::parse(&text).map_err(anyhow::Error::msg)?;
    let current = current(&cfg);
    term.say("Who provides the model that looks and decides?");
    for (pair, number) in PROVIDERS.chunks(2).zip([1, 3, 5]) {
        let line = pair
            .iter()
            .enumerate()
            .map(|(i, p)| format!("{} {}", number + i, p.name))
            .collect::<Vec<_>>()
            .join("   ");
        term.note(&line);
    }
    term.note(format!(
        "{CUSTOM} another endpoint, anything OpenAI-compatible"
    ));
    let chosen = term.choose("Provider", CUSTOM, current.filter(|c| *c >= 1).unwrap_or(1));
    let provider = if chosen == CUSTOM {
        custom_provider(term, &cfg, current)?
    } else {
        PROVIDERS[chosen - 1].clone()
    };
    let model_default = if provider.model.is_empty() {
        cfg.provider.model.clone()
    } else {
        provider.model.to_string()
    };
    let model = loop {
        let model = term.ask("Model", &model_default);
        if !model.is_empty() {
            break model;
        }
        if term.yes() {
            anyhow::bail!("a model name is needed for an endpoint of your own");
        }
        term.say("Please type the model's name.");
    };

    // The key: stored the first time, replaced when the provider changes
    // and the user agrees, kept in every other case.
    let had_key = key_path.is_file();
    let store_new = provider.key && !had_key;
    let replace = provider.key
        && had_key
        && current != Some(chosen)
        && term.confirm(
            &format!("Replace the saved key with one for {}?", provider.name),
            true,
        );
    if store_new || replace {
        let key = term.secret("API key (not shown as you type)")?;
        if key.is_empty() {
            term.missing("No key typed: the model is set up, the key can come later.");
        } else {
            store_key(key_path, &key)?;
            term.ok(format!(
                "Saved the key in {}, readable by you only.",
                xdg::show(key_path)
            ));
        }
    }
    let key_cmd = (provider.key && key_path.is_file()).then(|| PathBuf::from(xdg::show(key_path)));
    text = configure(
        &text,
        current,
        chosen,
        &provider,
        &model,
        key_cmd.as_deref(),
    )
    .map_err(anyhow::Error::msg)?;
    if existing.as_deref() != Some(text.as_str()) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &text)?;
    }
    let cfg = Config::parse(&text).map_err(anyhow::Error::msg)?;
    if provider.key && key_path.is_file() {
        match cfg.build_provider() {
            Ok(built) => match crate::ping_model(built.as_ref()).await {
                Ok(line) => term.ok(format!("the key works: {line}")),
                Err(e) => {
                    term.missing(format!("the model did not answer: {}", hide(&e, key_path)));
                    term.fix("Check the key and the model name, then: wingsuit doctor --ping");
                }
            },
            Err(e) => {
                term.missing(format!(
                    "the model cannot be reached: {}",
                    hide(&e, key_path)
                ));
                term.fix("wingsuit doctor --ping");
            }
        }
    }
    let host = cfg
        .provider
        .base_url
        .as_deref()
        .and_then(wingsuit_core::provider::host_of)
        .unwrap_or_else(|| "this machine".into());
    Ok(format!("{model} at {host}"))
}

fn custom_provider(
    term: &Terminal,
    cfg: &Config,
    current: Option<usize>,
) -> anyhow::Result<Provider> {
    let old_base = if current == Some(0) {
        cfg.provider.base_url.clone().unwrap_or_default()
    } else {
        String::new()
    };
    let base = term.ask("Endpoint, such as https://api.example.com/v1", &old_base);
    let old_model = if current == Some(0) {
        cfg.provider.model.clone()
    } else {
        String::new()
    };
    let model = term.ask("Model", &old_model);
    custom(&base, &model).map_err(anyhow::Error::msg)
}

/// An error message with the key, should the endpoint have echoed it back,
/// replaced.
fn hide(text: &str, key_path: &Path) -> String {
    match std::fs::read_to_string(key_path) {
        Ok(key) => {
            let key = key.trim();
            if key.is_empty() {
                text.to_string()
            } else {
                text.replace(key, "[hidden]")
            }
        }
        Err(_) => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zai() -> &'static Provider {
        &PROVIDERS[0]
    }

    #[test]
    fn the_first_provider_is_the_readmes_example() {
        assert_eq!(zai().name, "Z.ai GLM");
        assert_eq!(zai().model, "glm-5.3-flash");
        assert_eq!(zai().base_url, "https://api.z.ai/api/coding/paas/v4");
        assert!(zai().key && zai().thinking_off);
        assert!(!PROVIDERS[5].key, "Ollama is on this machine");
        for provider in PROVIDERS.iter().skip(1).take(4) {
            assert!(
                provider.base_url.starts_with("https://"),
                "{}",
                provider.name
            );
            assert!(!provider.model.is_empty());
        }
        let names: Vec<&str> = PROVIDERS.iter().map(|p| p.name).collect();
        assert_eq!(
            names.iter().collect::<std::collections::HashSet<_>>().len(),
            names.len()
        );
    }

    #[test]
    fn a_fresh_config_is_filled_in_and_its_comments_stay() {
        let out = configure(
            EXAMPLE_CONFIG,
            None,
            1,
            zai(),
            "glm-5.3-flash",
            Some(Path::new("/home/u/.config/wingsuit/api_key")),
        )
        .unwrap();
        let cfg = Config::parse(&out).unwrap();
        assert_eq!(cfg.provider.model, "glm-5.3-flash");
        assert_eq!(
            cfg.provider.base_url.as_deref(),
            Some(zai().base_url.as_ref())
        );
        assert_eq!(
            cfg.provider.api_key_cmd.as_deref(),
            Some(
                &[
                    "cat".to_string(),
                    "/home/u/.config/wingsuit/api_key".to_string()
                ][..]
            )
        );
        assert_eq!(
            cfg.provider.extra_body.unwrap()["thinking"]["type"].as_str(),
            Some("disabled")
        );
        assert!(out.contains("# A vision model. Examples:"));
        assert!(out.contains("[guard]\n# A smaller model reviews steps."));
    }

    #[test]
    fn changing_the_provider_leaves_nothing_of_the_old_one() {
        let first = configure(EXAMPLE_CONFIG, None, 1, zai(), "glm-5.3-flash", None).unwrap();
        let openai = configure(&first, Some(1), 2, &PROVIDERS[1], "gpt-5.4-mini", None).unwrap();
        let cfg = Config::parse(&openai).unwrap();
        assert_eq!(cfg.provider.kind, ProviderKind::OpenAi);
        assert_eq!(
            cfg.provider.base_url.as_deref(),
            Some("https://api.openai.com/v1")
        );
        assert!(
            cfg.provider.extra_body.is_none(),
            "OpenAI has no thinking switch"
        );
        assert!(cfg.agent.step_mode == Config::default().agent.step_mode);
        // Staying with the provider only moves the model.
        let again = configure(&first, Some(1), 1, zai(), "glm-5.4", None).unwrap();
        assert_eq!(Config::parse(&again).unwrap().provider.model, "glm-5.4");
        assert_eq!(
            Config::parse(&again).unwrap().provider.extra_body.unwrap()["thinking"]["type"]
                .as_str(),
            Some("disabled")
        );
        // An endpoint of the user's own is number 0, and needs a model.
        let own = custom(" https://api.example.com/v1 ", "m").unwrap();
        assert_eq!(own.base_url, "https://api.example.com/v1");
        assert!(own.key);
        assert!(
            !custom("http://127.0.0.1:8080/v1", "m").unwrap().key,
            "on this machine"
        );
        assert!(custom("not a url", "m").is_err());
        assert!(custom("ftp://example.com", "m").is_err());
    }

    #[test]
    fn the_key_is_stored_readable_by_its_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join("api_key");
        store_key(&path, "  sk-test-123\n").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sk-test-123\n");
        // A file that was wider before is narrowed.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        store_key(&path, "sk-other").unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "sk-other\n");
        assert!(store_key(&path, "   ").is_err());
    }

    #[test]
    fn the_provider_of_the_settings_is_found_by_its_endpoint() {
        let fresh = Config::parse(EXAMPLE_CONFIG).unwrap();
        assert_eq!(current(&fresh), None);
        let own =
            Config::parse("[provider]\nmodel = \"m\"\nbase_url = \"https://mine.example/v1\"\n")
                .unwrap();
        assert_eq!(current(&own), Some(0));
        let ollama = Config::parse("[provider]\nkind = \"ollama\"\nmodel = \"m\"\n").unwrap();
        assert_eq!(
            current(&ollama),
            None,
            "no endpoint written, the kind's own is used"
        );
    }
}
