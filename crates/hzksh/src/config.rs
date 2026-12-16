//! `~/.config/hzksh/config.toml`: prompt, colors and plugins.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hzksh_api::PluginConfig;

use crate::ShellError;

pub const CONFIG_INVALID: &str = "CONFIG_INVALID";
pub const DEFAULT_CONFIG: &str = include_str!("../assets/config.default.toml");

#[derive(Debug, Default)]
pub struct Config {
    pub table: toml::Table,
    /// The theme file `[colors] theme` names, read once at load.
    pub theme_file: Option<crate::theme::ThemeFile>,
    enabled: HashMap<String, bool>,
    plugin_configs: HashMap<String, PluginConfig>,
}

impl Config {
    /// Parses a config file's text. `[plugins] name = false` turns a plugin
    /// off; `[plugins.name]` passes it options (and may hold `enabled`).
    pub fn parse(text: &str) -> Result<Self, ShellError> {
        let table: toml::Table = text
            .parse()
            .map_err(|error: toml::de::Error| ShellError::new(CONFIG_INVALID, error.to_string()))?;
        let mut config = Config::default();
        let plugins = table.get("plugins").and_then(toml::Value::as_table);
        for (name, value) in plugins.into_iter().flatten() {
            match value {
                toml::Value::Boolean(on) => {
                    config.enabled.insert(name.clone(), *on);
                }
                toml::Value::Table(options) => {
                    let on = options
                        .get("enabled")
                        .and_then(toml::Value::as_bool)
                        .unwrap_or(true);
                    config.enabled.insert(name.clone(), on);
                    config
                        .plugin_configs
                        .insert(name.clone(), PluginConfig::new(options.clone()));
                }
                _ => {
                    return Err(ShellError::new(
                        CONFIG_INVALID,
                        format!("plugins.{name} must be true/false or a table"),
                    ));
                }
            }
        }
        config.table = table;
        Ok(config)
    }

    /// Reads `path`. A missing file gives the defaults; an invalid one gives
    /// the defaults plus the error to show.
    pub fn load(path: &Path) -> (Self, Option<ShellError>) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return (Config::default(), None);
        };
        match Config::parse(&text) {
            Ok(mut config) => {
                let themes = path.parent().map(|dir| dir.join("themes"));
                let error = config.resolve_theme(themes.as_deref()).err();
                (config, error)
            }
            Err(error) => {
                let message = format!("{}: {}", path.display(), error.message);
                (
                    Config::default(),
                    Some(ShellError::new(error.code, message)),
                )
            }
        }
    }

    /// Reads the theme file `[colors] theme` names, from `user_dir` or the
    /// built-in ones. An unknown or broken theme leaves the default colors.
    pub fn resolve_theme(&mut self, user_dir: Option<&Path>) -> Result<(), ShellError> {
        let name = self
            .section("colors")
            .and_then(|colors| colors.get("theme"))
            .and_then(toml::Value::as_str)
            .map(str::to_owned);
        self.theme_file = None;
        let Some(name) = name else {
            return Ok(());
        };
        self.theme_file = crate::theme::ThemeFile::find(&name, user_dir)?;
        Ok(())
    }

    pub fn is_enabled(&self, plugin: &str) -> bool {
        self.enabled.get(plugin).copied().unwrap_or(true)
    }

    pub fn plugin_configs(&self) -> &HashMap<String, PluginConfig> {
        &self.plugin_configs
    }

    /// `[section] key` as a table, for the prompt and segments.
    pub fn section(&self, name: &str) -> Option<&toml::Table> {
        self.table.get(name).and_then(toml::Value::as_table)
    }
}

pub fn config_dir(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if let Some(dir) = vars("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("hzksh"));
    }
    vars("HOME").map(|home| PathBuf::from(home).join(".config/hzksh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_parses() {
        let config = Config::parse(DEFAULT_CONFIG).unwrap();
        assert!(config.is_enabled("git"));
        assert!(config.section("prompt").is_some());
    }

    #[test]
    fn plugin_switches_and_options() {
        let config = Config::parse(
            "[plugins]\nsudo = false\n[plugins.nvm]\nauto_use_nvmrc = true\n[plugins.z]\nenabled = false\n",
        )
        .unwrap();
        assert!(!config.is_enabled("sudo"));
        assert!(!config.is_enabled("z"));
        assert!(config.is_enabled("nvm"));
        assert!(config.is_enabled("unlisted"));
        assert!(config.plugin_configs()["nvm"].bool("auto_use_nvmrc", false));
    }

    #[test]
    fn invalid_config_reports_line() {
        let error = Config::parse("[prompt\n").unwrap_err();
        assert_eq!(error.code, CONFIG_INVALID);
        assert!(error.message.contains("line 1"), "{}", error.message);
        assert!(Config::parse("[plugins]\ngit = 1\n").is_err());
    }
}
