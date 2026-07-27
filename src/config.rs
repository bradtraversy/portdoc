//! Persisted local config (feature 13b): a small JSON file in the platform
//! config directory. Unreadable or malformed config degrades to the default
//! instead of failing; the file only matters once the user changes something.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub ignored_services: Vec<String>,
    #[serde(default = "default_editor")]
    pub editor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background_port: Option<u16>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ignored_services: Vec::new(),
            editor: default_editor(),
            background_port: None,
        }
    }
}

fn default_editor() -> String {
    "code".to_string()
}

impl Config {
    /// Returns true when the config actually changed.
    pub fn set_ignored(&mut self, service_id: &str, ignored: bool) -> bool {
        let present = self.ignored_services.iter().any(|s| s == service_id);
        match (ignored, present) {
            (true, false) => {
                self.ignored_services.push(service_id.to_string());
                true
            }
            (false, true) => {
                self.ignored_services.retain(|s| s != service_id);
                true
            }
            _ => false,
        }
    }

    /// Argv for opening `root` in the configured editor. A blank or
    /// whitespace-only value falls back to the default so a hand-edited
    /// config cannot brick the button.
    pub fn editor_argv(&self, root: &Path) -> Vec<String> {
        let editor = if self.editor.trim().is_empty() {
            default_editor()
        } else {
            self.editor.clone()
        };
        let mut argv: Vec<String> = editor.split_whitespace().map(str::to_string).collect();
        argv.push(root.to_string_lossy().into_owned());
        argv
    }
}

/// `~/.config/portdoc/config.json` on Linux; the platform equivalent elsewhere.
pub fn config_path() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("portdoc").join("config.json"))
}

pub fn load(path: &Path) -> Config {
    fs::read_to_string(path)
        .ok()
        .and_then(|body| serde_json::from_str(&body).ok())
        .unwrap_or_default()
}

/// Write-then-rename so a crash mid-save never leaves a truncated config.
pub fn save(path: &Path, config: &Config) -> io::Result<()> {
    let body = serde_json::to_string_pretty(config).map_err(io::Error::other)?;
    crate::atomic_file::replace(path, body.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!("portdoc-config-test-{tag}-{}", std::process::id()))
    }

    #[test]
    fn missing_file_loads_default() {
        assert_eq!(
            load(Path::new("/nonexistent/config.json")),
            Config::default()
        );
    }

    #[test]
    fn malformed_and_unknown_fields_degrade_gracefully() {
        let base = temp_base("malformed");
        std::fs::create_dir_all(&base).expect("mkdir");
        let path = base.join("config.json");

        std::fs::write(&path, "{ not json").expect("write");
        assert_eq!(load(&path), Config::default(), "malformed json is default");

        std::fs::write(
            &path,
            r#"{ "ignored_services": ["svc-1"], "future_key": true }"#,
        )
        .expect("write");
        assert_eq!(
            load(&path).ignored_services,
            vec!["svc-1"],
            "unknown keys are tolerated"
        );
        assert_eq!(load(&path).background_port, None);

        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn save_round_trips_and_creates_the_directory() {
        let base = temp_base("roundtrip");
        let path = base.join("nested").join("config.json");

        let mut config = Config::default();
        config.set_ignored("svc-3000-node", true);
        config.background_port = Some(7799);
        save(&path, &config).expect("save");
        assert_eq!(load(&path), config);

        config.background_port = Some(7800);
        save(&path, &config).expect("replace");
        assert_eq!(load(&path), config);

        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn editor_defaults_and_survives_old_configs() {
        assert_eq!(Config::default().editor, "code");
        let base = temp_base("editor-default");
        std::fs::create_dir_all(&base).expect("mkdir");
        let path = base.join("config.json");

        // a pre-16c config file has no editor key
        std::fs::write(&path, r#"{ "ignored_services": ["svc-1"] }"#).expect("write");
        let cfg = load(&path);
        assert_eq!(cfg.editor, "code", "missing key gets the default");
        assert_eq!(cfg.ignored_services, vec!["svc-1"]);
        assert_eq!(cfg.background_port, None);

        std::fs::write(&path, r#"{ "editor": "cursor" }"#).expect("write");
        assert_eq!(load(&path).editor, "cursor");

        std::fs::remove_dir_all(&base).expect("cleanup");
    }

    #[test]
    fn editor_argv_splits_and_appends_the_root() {
        let root = Path::new("/home/brad/Code/portdoc");
        let mut cfg = Config::default();
        assert_eq!(
            cfg.editor_argv(root),
            vec!["code", "/home/brad/Code/portdoc"]
        );

        cfg.editor = "code -n".to_string();
        assert_eq!(
            cfg.editor_argv(root),
            vec!["code", "-n", "/home/brad/Code/portdoc"]
        );

        cfg.editor = "   ".to_string();
        assert_eq!(
            cfg.editor_argv(root),
            vec!["code", "/home/brad/Code/portdoc"],
            "blank editor falls back to the default"
        );
    }

    #[test]
    fn set_ignored_dedupes_and_unignores() {
        let mut config = Config::default();
        assert!(config.set_ignored("a", true));
        assert!(!config.set_ignored("a", true), "second ignore is a no-op");
        assert_eq!(config.ignored_services, vec!["a"]);

        assert!(config.set_ignored("a", false));
        assert!(
            !config.set_ignored("a", false),
            "second unignore is a no-op"
        );
        assert!(config.ignored_services.is_empty());
    }
}
