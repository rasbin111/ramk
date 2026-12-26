use eframe::egui::Color32;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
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
    /// Colours for kinds of code, on top of `syntax_theme` (see the README).
    pub syntax_colors: BTreeMap<String, String>,
    pub theme: HashMap<String, String>,
    pub keys: HashMap<String, String>,
    pub completion_keys: HashMap<String, String>,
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

/// Defaults, then the preset named by the settings, then the settings themselves,
/// so anything you write yourself wins over the preset.
fn build(layers: &[toml::Table]) -> (toml::Table, Option<String>) {
    let mut table = defaults();
    let mut unknown = None;
    let wanted = layers
        .iter()
        .rev()
        .find_map(|t| t.get("preset").and_then(|v| v.as_str()))
        .filter(|name| !name.is_empty());
    if let Some(name) = wanted {
        // Presets can also be defined in your own settings.
        let mut known = defaults();
        for layer in layers {
            merge(&mut known, layer.clone());
        }
        match known.get("presets").and_then(|p| p.get(name)).cloned() {
            Some(toml::Value::Table(preset)) => merge(&mut table, preset),
            _ => unknown = Some(format!("Unknown preset \"{name}\"")),
        }
    }
    for layer in layers {
        merge(&mut table, layer.clone());
    }
    (table, unknown)
}

/// The built-in settings, without reading any file.
#[cfg(test)]
pub fn builtin() -> Config {
    defaults().try_into().expect("built-in config is valid")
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
    let mut kept: Vec<toml::Table> = vec![];
    let mut error = None;
    for path in [user, project_settings()] {
        // Try each file on its own, so one mistake does not spoil the rest.
        let mut one = toml::Table::new();
        match layer(&mut one, &path) {
            Ok(()) => {
                kept.push(one);
                if build(&kept).0.try_into::<Config>().is_err() {
                    kept.pop();
                    error = Some(format!("{}: a setting has the wrong type", path.display()));
                }
            }
            Err(e) => error = Some(e),
        }
    }
    let (table, unknown) = build(&kept);
    let config = table.try_into().expect("built-in config is valid");
    let note = error.map(|e| format!("Settings skipped. {e}")).or(unknown);
    (config, note)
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

    #[test]
    fn a_preset_sits_between_the_defaults_and_your_settings() {
        let mut mine = toml::Table::new();
        let path = std::env::temp_dir().join("ramk-preset-test.json");
        fs::write(&path, r##"{ "preset": "gruber-darker", "theme": { "cursor": "#ff0000" } }"##).unwrap();
        layer(&mut mine, &path).unwrap();
        let (table, unknown) = build(&[mine]);
        assert!(unknown.is_none());
        let config: Config = table.try_into().unwrap();
        assert_eq!(config.theme["background"], "#181818");
        assert_eq!(config.theme["cursor"], "#ff0000"); // yours wins
        assert_eq!(config.syntax_theme, "plain");
        assert_eq!(config.syntax_colors["keyword"], "#ffdd33");
        let mut typo = toml::Table::new();
        typo.insert("preset".into(), toml::Value::String("gruber".into()));
        assert!(build(&[typo]).1.is_some());
        let nord: Config = build(&[]).0.try_into().unwrap();
        assert_eq!(nord.theme["background"], "#2e3440");
    }

    #[test]
    fn completion_keys_can_be_changed() {
        let mut table = defaults();
        let path = std::env::temp_dir().join("ramk-completion-keys-test.json");
        fs::write(&path, r#"{ "completion_keys": { "Tab": "next", "S-Tab": "previous" } }"#).unwrap();
        layer(&mut table, &path).unwrap();
        let config: Config = table.try_into().unwrap();
        assert_eq!(config.completion_keys["Tab"], "next");
        assert_eq!(config.completion_keys["S-Tab"], "previous");
        assert_eq!(config.completion_keys["Enter"], "accept"); // untouched
        assert_eq!(config.completion_keys["Down"], "next");
    }
}
