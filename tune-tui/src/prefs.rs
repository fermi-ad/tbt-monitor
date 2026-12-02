use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::data::{MAX_SHOTS, TurnRange};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    #[default]
    Live,
    Saved,
    Orbit,
    Spec,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    ByShot,
    #[default]
    Tune,
    Orbit,
}

impl View {
    pub fn name(self) -> &'static str {
        match self {
            Self::ByShot => "By shot",
            Self::Tune => "Tune/turn",
            Self::Orbit => "Shot orbit",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneChoice {
    H,
    V,
    #[default]
    Both,
}

impl PlaneChoice {
    pub fn indices(self) -> &'static [usize] {
        match self {
            Self::H => &[0],
            Self::V => &[1],
            Self::Both => &[0, 1],
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub screen: Screen,
    pub view: View,
    pub range: TurnRange,
    pub depth: usize,
    pub planes: PlaneChoice,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            screen: Screen::Live,
            view: View::Tune,
            range: TurnRange::STANDARD,
            depth: 20,
            planes: PlaneChoice::Both,
        }
    }
}

impl Preferences {
    fn validate(&self) -> Result<()> {
        self.range.validate()?;
        ensure!(
            (1..=MAX_SHOTS).contains(&self.depth),
            "Use a history depth of 1–{MAX_SHOTS}"
        );
        Ok(())
    }

    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error).context("Read personal display preferences"),
        };
        ensure!(
            bytes.len() <= 8 * 1024,
            "Personal display preferences exceed 8 KiB"
        );
        let settings: Self =
            serde_json::from_slice(&bytes).context("Decode personal display preferences")?;
        settings.validate()?;
        Ok(settings)
    }

    pub fn save(&self, path: Option<&Path>) -> Result<()> {
        self.validate()?;
        let path = path.context("No personal settings directory")?;
        let parent = path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).context("Create personal settings directory")?;
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let temporary = parent.join(format!(".tune-tui-{}-{nonce}.tmp", std::process::id()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .context("Create temporary preferences")?;
        let result = (|| -> Result<()> {
            serde_json::to_writer_pretty(&mut file, self)?;
            writeln!(&mut file)?;
            file.sync_all()?;
            fs::rename(&temporary, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(temporary);
        }
        result.context("Save personal display preferences")
    }
}

pub fn preferences_path() -> Option<PathBuf> {
    if let Some(path) = env::var_os("TUNE_TUI_PREFS_FILE").filter(|path| !path.is_empty()) {
        return Some(path.into());
    }
    let dir = env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(dir.join("tune-tui/preferences.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preference_defaults_and_validation() {
        let prefs: Preferences = serde_json::from_str("{}").unwrap();
        assert_eq!(prefs, Preferences::default());
        let prefs: Preferences =
            serde_json::from_str(r#"{"range":{"start":1,"end":999}}"#).unwrap();
        assert!(prefs.validate().is_err());
        let prefs: Preferences = serde_json::from_str(r#"{"depth":201}"#).unwrap();
        assert!(prefs.validate().is_err());
        assert!(serde_json::from_str::<Preferences>(r#"{"beam_threshold":3}"#).is_err());
    }
}
