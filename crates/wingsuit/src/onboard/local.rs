//! The two local models: what they buy, where they come from, how they
//! are checked, and how the settings are pointed at them.

use std::path::PathBuf;

use anyhow::Result;

use super::{Options, distro::Distro, terminal::Terminal};
use wingsuit_core::config::Paths;

/// Where the model files live.
pub fn models_dir() -> Option<PathBuf> {
    super::xdg::data_home().map(|d| d.join("wingsuit/models"))
}

/// Part 4. True when the models are in place and the settings point at them.
pub async fn offer(
    term: &Terminal,
    _distro: &Distro,
    _paths: &Paths,
    _options: &Options,
) -> Result<bool> {
    term.say("Not offered by this build yet.");
    Ok(false)
}
