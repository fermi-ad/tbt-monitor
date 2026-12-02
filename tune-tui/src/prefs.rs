use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use bpm_views::views::dring::tune::recent::{DEFAULT_VERTICAL_MINIMUM, FULL_TUNE_FIT_COUNT};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::data::{MAX_SHOTS, TurnRange};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    #[default]
    Live,
    Tune,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneChoice {
    H,
    V,
    #[default]
    Both,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub screen: Screen,
    pub view: View,
    pub range: TurnRange,
    pub depth: usize,
    pub planes: PlaneChoice,
    pub vertical_minimum: usize,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            screen: Screen::Live,
            view: View::Tune,
            range: TurnRange::STANDARD,
            depth: 20,
            planes: PlaneChoice::Both,
            vertical_minimum: DEFAULT_VERTICAL_MINIMUM,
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
        ensure!(
            (1..=FULL_TUNE_FIT_COUNT).contains(&self.vertical_minimum),
            "Use a vertical fit minimum of 1–{FULL_TUNE_FIT_COUNT}"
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
        assert_eq!(prefs.vertical_minimum, DEFAULT_VERTICAL_MINIMUM);
        let prefs: Preferences =
            serde_json::from_str(r#"{"range":{"start":1,"end":999}}"#).unwrap();
        assert!(prefs.validate().is_err());
        let prefs: Preferences = serde_json::from_str(r#"{"depth":201}"#).unwrap();
        assert!(prefs.validate().is_err());
        assert!(serde_json::from_str::<Preferences>(r#"{"beam_threshold":3}"#).is_err());

        let prefs: Preferences = serde_json::from_str(r#"{"vertical_minimum":28}"#).unwrap();
        prefs.validate().unwrap();
        assert_eq!(prefs.vertical_minimum, 28);
        let encoded = serde_json::to_string(&prefs).unwrap();
        assert_eq!(
            serde_json::from_str::<Preferences>(&encoded).unwrap(),
            prefs
        );

        for vertical_minimum in [0, FULL_TUNE_FIT_COUNT + 1] {
            let prefs = Preferences {
                vertical_minimum,
                ..Preferences::default()
            };
            assert!(prefs.validate().is_err());
        }
    }
}
