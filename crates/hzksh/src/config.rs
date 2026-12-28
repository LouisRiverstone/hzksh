//! `~/.config/hzksh/config.toml`: prompt, colors and plugins.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hzksh_api::PluginConfig;

use crate::ShellError;

pub const CONFIG_INVALID: &str = "CONFIG_INVALID";
pub const DEFAULT_CONFIG: &str = include_str!("../assets/config.default.toml");

/// Plugins that change what happens outside the prompt (network, the
/// terminal session): they run only when `[plugins]` turns them on.
pub const OFF_BY_DEFAULT: [&str; 2] = ["git_auto_fetch", "tmux"];

/// A key that changed name: `(old section, old key, new section, new
/// key, version of the change)`. The old name keeps working, with a note
/// that names the new one, until a whole release has gone by with that
/// note; only then may it leave this table. `hzksh config migrate`
/// rewrites the file.
pub type Renamed = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
);

pub const RENAMED: [Renamed; 3] = [
    ("prompt", "style", "prompt", "design", "0.7.0"),
    (
        "plugins.sys",
        "duration_threshold_ms",
        "plugins.duration",
        "threshold_ms",
        "0.2.0",
    ),
    (
        "plugins.sys",
        "time_format",
        "plugins.time",
        "format",
        "0.2.0",
    ),
];

/// The table at the dotted `section` (`plugins.sys`), when there is one.
fn table_at<'a>(table: &'a mut toml::Table, section: &str) -> Option<&'a mut toml::Table> {
    section.split('.').try_fold(table, |table, name| {
        table.get_mut(name).and_then(toml::Value::as_table_mut)
    })
}

/// The table at `section`, created when missing.
fn table_or_new<'a>(table: &'a mut toml::Table, section: &str) -> Option<&'a mut toml::Table> {
    section.split('.').try_fold(table, |table, name| {
        table
            .entry(name)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
    })
}

/// Moves each renamed key of `table` to its new name (when the new one is
/// not set too) and returns the renames found. A section left empty by the
/// move goes away, so `[plugins.sys]` does not read as a plugin.
fn apply_renames(table: &mut toml::Table) -> Vec<Renamed> {
    let mut found = Vec::new();
    for renamed in RENAMED {
        let (old_section, old_key, new_section, new_key, _) = renamed;
        let Some(value) = table_at(table, old_section).and_then(|old| old.remove(old_key)) else {
            continue;
        };
        found.push(renamed);
        if let Some(new) = table_or_new(table, new_section) {
            new.entry(new_key).or_insert(value);
        }
        let Some((parent, name)) = old_section.rsplit_once('.') else {
            continue;
        };
        let empty = table_at(table, old_section).is_some_and(|old| old.is_empty());
        if let Some(parent) = table_at(table, parent).filter(|_| empty) {
            parent.remove(name);
        }
    }
    found
}

/// The name `[host.<name>]` is matched against: the host name up to its
/// first dot.
pub fn this_host() -> String {
    let name = nix::unistd::gethostname()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.split('.').next().unwrap_or_default().to_owned()
}

/// `[host.<name>]` of this computer laid over the rest of the file, table by
/// table, and every `[host.*]` taken out: one config.toml shared through
/// `hzksh sync` can still set a font or a PATH for one machine.
pub fn apply_host(table: &mut toml::Table, host: &str) {
    let Some(toml::Value::Table(mut hosts)) = table.remove("host") else {
        return;
    };
    let Some(toml::Value::Table(overlay)) = hosts.remove(host) else {
        return;
    };
    fn merge(base: &mut toml::Table, overlay: toml::Table) {
        for (key, value) in overlay {
            match (base.get_mut(&key), value) {
                (Some(toml::Value::Table(inner)), toml::Value::Table(more)) => merge(inner, more),
                (_, value) => {
                    base.insert(key, value);
                }
            }
        }
    }
    merge(table, overlay);
}

#[derive(Debug, Default)]
pub struct Config {
    pub table: toml::Table,
    /// The theme file `[colors] theme` names, read once at load.
    pub theme_file: Option<crate::theme::ThemeFile>,
    enabled: HashMap<String, bool>,
    plugin_configs: HashMap<String, PluginConfig>,
    /// The file's text, to name the line of each problem.
    pub(crate) source: String,
    /// Keys the file sets by an old name (already moved to the new one).
    pub renamed: Vec<Renamed>,
}

impl Config {
    /// Parses a config file's text. `[plugins] name = false` turns a plugin
    /// off; `[plugins.name]` passes it options (and may hold `enabled`).
    pub fn parse(text: &str) -> Result<Self, ShellError> {
        let mut table: toml::Table = text
            .parse()
            .map_err(|error: toml::de::Error| ShellError::new(CONFIG_INVALID, error.to_string()))?;
        apply_host(&mut table, &this_host());
        let mut config = Config {
            renamed: apply_renames(&mut table),
            ..Config::default()
        };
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
                // Reported by `problems`; the rest of the file still loads.
                _ => {}
            }
        }
        // The `ai` plugin is configured by its own section, `[ai]`.
        if let Some(ai) = table.get("ai").and_then(toml::Value::as_table) {
            config
                .plugin_configs
                .insert("ai".to_owned(), PluginConfig::new(ai.clone()));
        }
        config.table = table;
        config.source = text.to_owned();
        Ok(config)
    }

    /// Reads `path`. A missing file gives the defaults; an unreadable or
    /// invalid one gives the defaults plus the error to show.
    pub fn load(path: &Path) -> (Self, Option<ShellError>) {
        let shown = || {
            let home = std::env::var_os("HOME").map(PathBuf::from);
            crate::config_check::tilde(path, home.as_deref())
        };
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (Config::default(), None);
            }
            Err(error) => {
                let error = ShellError::new(CONFIG_INVALID, format!("{}: {error}", shown()));
                return (Config::default(), Some(error));
            }
        };
        match Config::parse(&text) {
            Ok(mut config) => {
                let themes = path.parent().map(|dir| dir.join("themes"));
                let error = config.resolve_theme(themes.as_deref()).err();
                (config, error)
            }
            Err(error) => {
                let detail = match text.parse::<toml::Table>() {
                    Err(syntax) => crate::config_check::explain_syntax(&text, &syntax),
                    Ok(_) => format!(": {}", error.message),
                };
                (
                    Config::default(),
                    Some(ShellError::new(error.code, format!("{}{detail}", shown()))),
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
        self.enabled
            .get(plugin)
            .copied()
            .unwrap_or(!OFF_BY_DEFAULT.contains(&plugin))
    }

    pub fn plugin_configs(&self) -> &HashMap<String, PluginConfig> {
        &self.plugin_configs
    }

    /// `[section] key` as a table, for the prompt and segments.
    pub fn section(&self, name: &str) -> Option<&toml::Table> {
        self.table.get(name).and_then(toml::Value::as_table)
    }
}

/// Keys config.toml may hold: the ones the default config documents (in
/// comments), per section; `""` is the top level.
pub(crate) fn documented_keys() -> HashMap<String, Vec<String>> {
    let mut keys: HashMap<String, Vec<String>> = HashMap::new();
    let mut section = String::new();
    for line in DEFAULT_CONFIG.lines() {
        let line = line.trim_start_matches('#').trim();
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.split(']').next())
        {
            section = name.to_owned();
            keys.entry(section.clone()).or_default();
            continue;
        }
        let Some((key, _)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c);
        if !key.is_empty() && key.chars().all(plain) {
            keys.entry(section.clone())
                .or_default()
                .push(key.to_owned());
        }
    }
    // Read but no longer documented: the name `design` replaced.
    keys.entry("prompt".to_owned())
        .or_default()
        .push("style".to_owned());
    keys
}

/// For a key written outside any section: the sections that have it, such
/// as `mode` when the `[icons]` line above it is still commented out.
fn belongs_in(known: &HashMap<String, Vec<String>>, key: &str) -> String {
    let mut sections: Vec<String> = known
        .iter()
        .filter(|(section, keys)| !section.is_empty() && keys.iter().any(|k| k == key))
        .map(|(section, _)| format!("`[{section}]`"))
        .collect();
    let icon = key == "mode" || hzksh_api::icons::ICONS.iter().any(|icon| icon.name == key);
    if icon && !sections.iter().any(|s| s == "`[icons]`") {
        sections.push("`[icons]`".to_owned());
    }
    sections.sort();
    match sections.is_empty() {
        true => String::new(),
        false => format!(", it goes inside {}", sections.join(" or ")),
    }
}

impl Config {
    /// Keys and sections this config has but hzksh does not read, each with
    /// the near name meant, if any. `plugins` are the names of the built-in
    /// and user plugins. Options inside `[plugins.<name>]` and
    /// `[colors.segments]` belong to the plugins and are not checked.
    pub fn unknown_keys(&self, plugins: &[&str]) -> Vec<String> {
        let mut found: Vec<String> = self
            .unknown(plugins)
            .into_iter()
            .map(|(_, _, message)| message)
            .collect();
        found.sort();
        found
    }

    /// [`Config::unknown_keys`] with where each one is: `(section, key,
    /// message)`; an empty key is the section itself.
    pub(crate) fn unknown(&self, plugins: &[&str]) -> Vec<(String, String, String)> {
        let known = documented_keys();
        let mut found = Vec::new();
        let hint =
            |word: &str, candidates: Vec<&str>| match hzksh_api::fuzzy::closest(word, candidates) {
                Some(near) => format!(", did you mean `{near}`?"),
                None => String::new(),
            };
        let sections: Vec<&str> = known
            .keys()
            .map(String::as_str)
            .filter(|s| !s.contains('.'))
            .collect();
        for (key, value) in &self.table {
            // Checked by `custom_problems` and `secret_problems`: their
            // keys are named by the user.
            if key == "segments" || key == "secrets" || key == "profiles" {
                continue;
            }
            let Some(table) = value.as_table() else {
                let top = known
                    .get("")
                    .map(|keys| keys.iter().map(String::as_str).collect())
                    .unwrap_or_default();
                if !known.get("").is_some_and(|keys| keys.contains(key)) {
                    let near = match hint(key, top) {
                        near if near.is_empty() => belongs_in(&known, key),
                        near => near,
                    };
                    found.push((
                        String::new(),
                        key.clone(),
                        format!("unknown key `{key}`{near}"),
                    ));
                }
                continue;
            };
            let Some(keys) = known.get(key.as_str()) else {
                found.push((
                    key.clone(),
                    String::new(),
                    format!("unknown section `[{key}]`{}", hint(key, sections.clone())),
                ));
                continue;
            };
            let allowed: Vec<&str> = match key.as_str() {
                // The default config also names plugins by option table.
                "plugins" => plugins
                    .iter()
                    .copied()
                    .chain(keys.iter().map(String::as_str))
                    .chain(known.keys().filter_map(|s| s.strip_prefix("plugins.")))
                    .collect(),
                "icons" => hzksh_api::icons::ICONS
                    .iter()
                    .map(|icon| icon.name)
                    .chain(["mode"])
                    .collect(),
                _ => keys.iter().map(String::as_str).collect(),
            };
            for (name, inner) in table {
                let nested = inner.is_table() && key != "plugins";
                if nested && known.contains_key(&format!("{key}.{name}")) {
                    continue;
                }
                if !allowed.contains(&name.as_str()) {
                    let what = match key.as_str() {
                        "plugins" => "plugin",
                        _ => "key",
                    };
                    let near = match hint(name, allowed.clone()) {
                        near if near.is_empty() && what == "key" => belongs_in(&known, name),
                        near => near,
                    };
                    found.push((
                        key.clone(),
                        name.clone(),
                        format!("unknown {what} `{key}.{name}`{near}"),
                    ));
                }
            }
        }
        found
    }
}

pub fn config_dir(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    hzksh_api::paths::config_home(vars).map(|dir| dir.join("hzksh"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_host_overrides_its_own_keys() {
        let mut table: toml::Table = "[prompt]\nlines = 2\ndesign = \"lean\"\n\
             [host.work.prompt]\nlines = 1\n[host.home.ui]\nlanguage = \"de\"\n"
            .parse()
            .unwrap();
        apply_host(&mut table, "work");
        assert_eq!(table["prompt"]["lines"].as_integer(), Some(1));
        assert_eq!(table["prompt"]["design"].as_str(), Some("lean"));
        assert!(table.get("host").is_none() && table.get("ui").is_none());
    }

    use super::*;

    #[test]
    fn old_key_names_still_work_with_a_note() {
        let text = "[prompt]\nstyle = \"classic\"\n[plugins.sys]\nduration_threshold_ms = 500\n";
        let config = Config::parse(text).unwrap();
        let design = config.section("prompt").and_then(|p| p.get("design"));
        assert_eq!(design.and_then(toml::Value::as_str), Some("classic"));
        let duration = config
            .plugin_configs()
            .get("duration")
            .map(|c| c.int("threshold_ms", 0));
        assert_eq!(duration, Some(500));
        assert!(!config.is_enabled("sys") || !config.plugin_configs().contains_key("sys"));
        assert!(config.unknown_keys(&["duration", "time"]).is_empty());
        let notes: Vec<String> = config
            .problems(&["duration", "time"], &[])
            .into_iter()
            .map(|problem| format!("{:?} {}", problem.line, problem.message))
            .collect();
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].starts_with("Some(2) `[prompt] style` is now `[prompt] design`"));
    }

    #[test]
    fn every_key_a_release_documented_is_still_read() {
        let known = documented_keys();
        let history = include_str!("../tests/fixtures/documented-keys.txt");
        for line in history.lines().filter(|line| !line.starts_with('#')) {
            let mut words = line.split(' ');
            let (Some(section), Some(key)) = (words.next(), words.next()) else {
                continue;
            };
            let section = if section == "-" { "" } else { section };
            let read = known
                .get(section)
                .is_some_and(|keys| keys.iter().any(|k| k == key));
            let renamed = RENAMED.iter().any(|(s, k, ..)| *s == section && *k == key);
            assert!(
                read || renamed,
                "`[{section}] {key}` ({line}) is neither read nor renamed"
            );
        }
    }

    #[test]
    fn a_key_outside_its_section_names_the_section() {
        let config = Config::parse("mode = \"nerd\"\ngit_staged = \"+\"\n").unwrap();
        assert_eq!(
            config.unknown_keys(&[]),
            [
                "unknown key `git_staged`, it goes inside `[icons]`",
                "unknown key `mode`, it goes inside `[editor]` or `[icons]`",
            ]
        );
    }

    #[test]
    fn a_key_in_the_wrong_section_names_the_right_one() {
        let config = Config::parse("[update]\nmotion = false\n").unwrap();
        assert_eq!(
            config.unknown_keys(&[]),
            ["unknown key `update.motion`, it goes inside `[ui]`"]
        );
    }

    #[test]
    fn unknown_keys_are_named_with_the_near_one() {
        let text = "colour = 1\n[prompt]\ndesing = \"lean\"\nstyle = \"lean\"\n\
                    [promt]\nx = 1\n[colors]\ntheme = \"dark\"\n[colors.segments]\nnode = 1\n\
                    [plugins]\ngti = false\nfzf = false\n[plugins.duration]\nanything = 1\n\
                    [icons]\nmode = \"nerd\"\ngit_stagd = \"+\"\n[terminal]\ntitle = false\n";
        let config = Config::parse(text).unwrap();
        assert_eq!(
            config.unknown_keys(&["git", "fzf", "duration"]),
            [
                "unknown key `colour`",
                "unknown key `icons.git_stagd`, did you mean `git_staged`?",
                "unknown key `prompt.desing`, did you mean `design`?",
                "unknown plugin `plugins.gti`, did you mean `git`?",
                "unknown section `[promt]`, did you mean `prompt`?",
            ]
        );
    }

    #[test]
    fn every_key_the_shell_reads_is_known() {
        let known = documented_keys();
        let read = [
            ("", "icons"),
            ("prompt", "design"),
            ("prompt", "blocks"),
            ("prompt", "separator"),
            ("prompt", "head"),
            ("prompt", "tail"),
            ("prompt", "lines"),
            ("prompt", "line1_prefix"),
            ("prompt", "line2_prefix"),
            ("prompt", "fill"),
            ("prompt", "brackets"),
            ("prompt", "joiner"),
            ("prompt", "right_side"),
            ("prompt", "add_newline"),
            ("prompt", "transient"),
            ("prompt", "left"),
            ("prompt", "right"),
            ("prompt", "char_ok"),
            ("prompt", "char_err"),
            ("prompt", "char_vi_normal"),
            ("prompt", "char_vi_visual"),
            ("prompt", "style"),
            ("editor", "mode"),
            ("colors", "theme"),
            ("colors", "prompt_bg"),
            ("terminal", "integration"),
            ("terminal", "title"),
            ("build", "source"),
            ("update", "check"),
            ("ui", "motion"),
            ("icons", "mode"),
        ];
        for (section, key) in read {
            let keys = known.get(section).unwrap();
            assert!(keys.iter().any(|k| k == key), "{section}.{key}");
        }
    }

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
        assert!(!config.is_enabled("tmux"));
        assert!(config.plugin_configs()["nvm"].bool("auto_use_nvmrc", false));
    }

    #[test]
    fn invalid_config_reports_line() {
        let error = Config::parse("[prompt\n").unwrap_err();
        assert_eq!(error.code, CONFIG_INVALID);
        assert!(error.message.contains("line 1"), "{}", error.message);
        // A plugin set to something else is one problem, not a lost file.
        let config = Config::parse("[plugins]\ngit = 1\nz = false\n").unwrap();
        assert!(config.is_enabled("git"));
        assert!(!config.is_enabled("z"));
    }

    #[test]
    fn a_broken_file_names_its_line_and_the_fix() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-cfg-syntax-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        std::fs::write(&file, "[colors]\ntheme = tokyo-night\"\n").unwrap();
        let (_, error) = Config::load(&file);
        let message = error.unwrap().message;
        assert!(
            message.ends_with(
                "config.toml:2: text needs quotes: theme = \"tokyo-night\"\n  \
                 the file was not loaded: the defaults are in use until it is fixed"
            ),
            "{message}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_a_missing_file_is_silent() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-cfg-read-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.toml");
        assert_eq!(Config::load(&file).1, None);
        std::fs::write(&file, b"[ui]\n# caf\xe9\n").unwrap();
        let message = Config::load(&file).1.unwrap().message;
        assert!(
            message.contains("config.toml: ") && message.contains("UTF-8"),
            "{message}"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
