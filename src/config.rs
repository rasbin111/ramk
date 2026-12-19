use eframe::egui::Color32;
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

const DEFAULT: &str = include_str!("../config.default.toml");

#[derive(Deserialize, Clone)]
pub struct Server {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    pub language: String,
}

#[derive(Deserialize, Clone)]
pub struct Formatter {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Deserialize)]
pub struct Config {
    pub font_size: f32,
    pub tab_width: usize,
    pub line_numbers: bool,
    pub large_file_mb: usize,
    pub max_file_mb: usize,
    pub relative_numbers: bool,
    pub shell: String,
    pub auto_complete: bool,
    pub enter_accepts_completion: bool,
    pub diagnostics: bool,
    pub word_completion: bool,
    pub format_on_save: bool,
    pub font_file: String,
    pub syntax_theme: String,
    pub theme: HashMap<String, String>,
    pub keys: HashMap<String, String>,
    pub normal: HashMap<String, String>,
    pub lsp: HashMap<String, Server>,
    pub format: HashMap<String, Formatter>,
}

impl Config {
    pub fn color(&self, name: &str) -> Color32 {
        self.theme
            .get(name)
            .and_then(|s| Color32::from_hex(s).ok())
            .unwrap_or(Color32::GRAY)
    }
}

/// Your settings, for every project.
pub fn user_settings() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| ".".into())
        .join("ramk")
        .join("settings.json")
}

/// Settings for the folder ramk was started in. They win over your own.
pub fn project_settings() -> PathBuf {
    std::env::current_dir().unwrap_or_default().join(".ramk").join("settings.json")
}

pub fn modified() -> Vec<Option<SystemTime>> {
    [user_settings(), project_settings()]
        .iter()
        .map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
        .collect()
}

/// Settings override defaults, table by table.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (key, value) in over {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn json_to_toml(value: serde_json::Value) -> Option<toml::Value> {
    use serde_json::Value as J;
    Some(match value {
        J::Null => return None,
        J::Bool(b) => toml::Value::Boolean(b),
        J::Number(n) => match n.as_i64() {
            Some(i) => toml::Value::Integer(i),
            None => toml::Value::Float(n.as_f64()?),
        },
        J::String(s) => toml::Value::String(s),
        J::Array(a) => toml::Value::Array(a.into_iter().filter_map(json_to_toml).collect()),
        J::Object(o) => toml::Value::Table(
            o.into_iter()
                .filter_map(|(k, v)| json_to_toml(v).map(|v| (k, v)))
                .collect(),
        ),
    })
}

/// Lay one settings file over `base`. A missing or empty file changes nothing.
fn layer(base: &mut toml::Table, path: &Path) -> Result<(), String> {
    let Ok(text) = fs::read_to_string(path) else { return Ok(()) };
    if text.trim().is_empty() {
        return Ok(());
    }
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    match json_to_toml(json) {
        Some(toml::Value::Table(t)) => {
            merge(base, t);
            Ok(())
        }
        _ => Err(format!("{}: expected a JSON object", path.display())),
    }
}

fn defaults() -> toml::Table {
    DEFAULT.parse().expect("built-in config is valid")
}

/// Returns the settings, plus an error message if a file had to be skipped.
pub fn load() -> (Config, Option<String>) {
    let user = user_settings();
    if !user.exists() {
        if let Some(dir) = user.parent() {
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(&user, "{}\n");
        }
    }
    let mut table = defaults();
    let mut error = None;
    for path in [user, project_settings()] {
        // Try each file on its own, so one mistake does not spoil the rest.
        let mut trial = table.clone();
        match layer(&mut trial, &path) {
            Ok(()) if trial.clone().try_into::<Config>().is_ok() => table = trial,
            Ok(()) => error = Some(format!("{}: a setting has the wrong type", path.display())),
            Err(e) => error = Some(e),
        }
    }
    let config = table.try_into().expect("built-in config is valid");
    (config, error.map(|e| format!("Settings skipped. {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_overrides_defaults() {
        let mut table = defaults();
        let path = std::env::temp_dir().join("ramk-settings-test.json");
        fs::write(&path, r#"{ "font_size": 20, "tab_width": 2, "keys": { "C-s": "none" }, "format": { "lua": { "command": "stylua", "args": ["-"] } } }"#).unwrap();
        layer(&mut table, &path).unwrap();
        let config: Config = table.try_into().unwrap();
        assert_eq!((config.font_size, config.tab_width), (20.0, 2));
        assert_eq!(config.keys["C-s"], "none");
        assert_eq!(config.keys["C-o"], "jump-back"); // other keys are kept
        assert_eq!(config.format["lua"].command, "stylua");
        assert!(config.format.contains_key("rs"));
        fs::write(&path, "{ not json").unwrap();
        assert!(layer(&mut defaults(), &path).is_err());
    }
}
