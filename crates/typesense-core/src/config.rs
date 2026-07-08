//! Persistent configuration (TOML) and on-disk paths.
//!
//! The config lives at `%APPDATA%\TypeSense\config.toml` on Windows (and the
//! platform-appropriate config dir elsewhere, so it can be exercised in tests).
//! Unknown/missing fields fall back to defaults, so upgrades never brick a
//! user's config.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use typesense_engine::EngineConfig;

use crate::CoreError;

/// Top-level configuration, serialized to TOML.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub general: General,
    pub correction: Correction,
    pub ai: Ai,
    pub apps: Apps,
    pub advanced: Advanced,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct General {
    /// Master on/off switch for corrections.
    pub enabled: bool,
    /// Primary language (only `"fr"` today; English is a future addition).
    pub language: String,
    /// Launch on Windows startup.
    pub autostart: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Correction {
    pub diacritics: bool,
    pub elision: bool,
    pub typos: bool,
    /// Leave common English words (`the`, `use`, `this`) untouched — for people
    /// who mix French and English. On by default.
    pub protect_english: bool,
    /// Minimum confidence to auto-apply a correction (0..1).
    pub min_confidence: f32,
    /// If true, pressing Backspace right after a correction reverts it and
    /// adds the token to the blocklist ("reject = learn").
    pub undo_reverts_and_learns: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Ai {
    /// Enable Mode 2 (local LLM) for ambiguous cases.
    pub enabled: bool,
    /// Path to a local GGUF model file.
    pub model_path: String,
    /// Max milliseconds to wait for the async model before giving up.
    pub timeout_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Apps {
    /// Executable names (e.g. `"game.exe"`) in which corrections are disabled.
    pub ignored: Vec<String>,
    /// Skip correction in password fields when detectable.
    pub skip_password_fields: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Advanced {
    /// Log verbosity: error|warn|info|debug|trace.
    pub log_level: String,
    /// Optional path to a full runtime lexicon TSV (e.g. Lexique 3.83).
    pub extra_lexicon_path: String,
}

impl Default for General {
    fn default() -> Self {
        General {
            enabled: true,
            language: "fr".into(),
            autostart: true,
        }
    }
}

impl Default for Correction {
    fn default() -> Self {
        Correction {
            diacritics: true,
            elision: true,
            typos: true,
            protect_english: true,
            min_confidence: 0.55,
            undo_reverts_and_learns: true,
        }
    }
}

impl Default for Ai {
    fn default() -> Self {
        Ai {
            enabled: false,
            model_path: String::new(),
            timeout_ms: 300,
        }
    }
}

impl Default for Apps {
    fn default() -> Self {
        Apps {
            ignored: Vec::new(),
            skip_password_fields: true,
        }
    }
}

impl Default for Advanced {
    fn default() -> Self {
        Advanced {
            log_level: "info".into(),
            extra_lexicon_path: String::new(),
        }
    }
}

impl Config {
    /// Load from `path`, or return defaults if the file does not exist.
    pub fn load(path: &Path) -> Result<Config, CoreError> {
        match std::fs::read_to_string(path) {
            Ok(s) => Ok(toml::from_str(&s)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(CoreError::Io(e)),
        }
    }

    /// Serialize to `path`, creating parent directories as needed.
    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let s = toml::to_string_pretty(self)?;
        std::fs::write(path, s)?;
        Ok(())
    }

    /// Project data directory (`%APPDATA%\TypeSense` on Windows).
    pub fn data_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("dev", "TypeSense", "TypeSense")
            .map(|d| d.data_dir().to_path_buf())
    }

    pub fn default_config_path() -> Option<PathBuf> {
        Self::data_dir().map(|d| d.join("config.toml"))
    }

    pub fn default_store_path() -> Option<PathBuf> {
        Self::data_dir().map(|d| d.join("personalization.json"))
    }

    /// Project the correction settings onto the engine's config.
    pub fn to_engine_config(&self) -> EngineConfig {
        EngineConfig {
            enable_diacritics: self.correction.diacritics,
            enable_elision: self.correction.elision,
            enable_typos: self.correction.typos,
            protect_english: self.correction.protect_english,
            min_confidence: self.correction.min_confidence,
            ..EngineConfig::default()
        }
    }

    /// True if corrections should be suppressed for the given foreground app.
    pub fn is_app_ignored(&self, exe_name: &str) -> bool {
        let exe = exe_name.to_ascii_lowercase();
        self.apps
            .ignored
            .iter()
            .any(|i| i.to_ascii_lowercase() == exe)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let c = Config::default();
        assert!(c.general.enabled);
        assert_eq!(c.general.language, "fr");
        assert!(!c.ai.enabled);
    }

    #[test]
    fn roundtrips_through_toml() {
        let mut c = Config::default();
        c.general.enabled = false;
        c.apps.ignored.push("game.exe".into());
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert!(!back.general.enabled);
        assert!(back.is_app_ignored("GAME.EXE"));
    }

    #[test]
    fn partial_toml_fills_defaults() {
        // A config written by an older version missing whole sections must load.
        let s = "[general]\nenabled = false\n";
        let c: Config = toml::from_str(s).unwrap();
        assert!(!c.general.enabled);
        assert_eq!(c.correction.min_confidence, 0.55); // filled from default
        assert!(c.correction.protect_english); // English guard on by default
        assert!(c.apps.skip_password_fields);
    }

    #[test]
    fn load_missing_file_yields_defaults() {
        let p = Path::new("/nonexistent/typesense/config.toml");
        let c = Config::load(p).unwrap();
        assert!(c.general.enabled);
    }
}
