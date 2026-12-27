//! Theme files: the built-in ones and `~/.config/hzksh/themes/<name>.toml`.
//!
//! ```toml
//! base = "dark"               # or "light": colors not given come from it
//!
//! [palette]                   # any 256-color the prompt uses is drawn with
//! red = "#ff5555"             # the entry of nearest hue
//! green = "#50fa7b"
//! foreground = "#f8f8f2"      # light grays
//! muted = "#6272a4"           # dark grays
//! background = "#282a36"      # the terminal's, for `hzksh theme check`
//!
//! [colors]                    # any key of config.toml's [colors]
//! keyword = "#ff79c6"
//!
//! [segments]                  # one color for a whole segment
//! node = "#50fa7b"
//! ```

use std::collections::HashMap;
use std::path::Path;

use super::Paint;
use super::palette::{NAMES, Palette};
use crate::ShellError;
use crate::config::CONFIG_INVALID;

/// A parsed theme file.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeFile {
    pub name: String,
    pub light: bool,
    pub palette: Option<Palette>,
    pub colors: toml::Table,
    pub segments: HashMap<String, Paint>,
}

/// `(name, source)` of every built-in theme.
pub const BUILTIN: &[(&str, &str)] = &[
    (
        "catppuccin",
        include_str!("../../assets/themes/catppuccin.toml"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../assets/themes/catppuccin-latte.toml"),
    ),
    ("dracula", include_str!("../../assets/themes/dracula.toml")),
    ("gruvbox", include_str!("../../assets/themes/gruvbox.toml")),
    ("nord", include_str!("../../assets/themes/nord.toml")),
    (
        "one-dark",
        include_str!("../../assets/themes/one-dark.toml"),
    ),
    (
        "solarized-dark",
        include_str!("../../assets/themes/solarized-dark.toml"),
    ),
    (
        "solarized-light",
        include_str!("../../assets/themes/solarized-light.toml"),
    ),
    (
        "tokyo-night",
        include_str!("../../assets/themes/tokyo-night.toml"),
    ),
];

/// Names that pick the plain 256-color themes, no file involved.
pub const BASES: [&str; 3] = ["dark", "light", "auto"];

fn invalid(name: &str, message: impl std::fmt::Display) -> ShellError {
    ShellError::new(CONFIG_INVALID, format!("theme {name}: {message}"))
}

fn paints(table: Option<&toml::Table>, name: &str) -> Result<Vec<(String, Paint)>, ShellError> {
    table
        .into_iter()
        .flatten()
        .map(|(key, value)| {
            Paint::parse(value)
                .map(|paint| (key.clone(), paint))
                .ok_or_else(|| invalid(name, format!("{key}: expected 0-255 or \"#rrggbb\"")))
        })
        .collect()
}

impl ThemeFile {
    pub fn parse(name: &str, text: &str) -> Result<Self, ShellError> {
        let table: toml::Table = text.parse().map_err(|error| invalid(name, error))?;
        let light = match table.get("base").and_then(toml::Value::as_str) {
            None | Some("dark") => false,
            Some("light") => true,
            Some(other) => {
                return Err(invalid(
                    name,
                    format!("base must be dark or light, not {other}"),
                ));
            }
        };
        let section = |key: &str| table.get(key).and_then(toml::Value::as_table);
        let palette = match section("palette") {
            None => None,
            Some(entries) => {
                let found: HashMap<String, Paint> =
                    paints(Some(entries), name)?.into_iter().collect();
                let fallback = |key: &str, default: u8| {
                    found.get(key).copied().unwrap_or(Paint::Fixed(default))
                };
                Some(Palette {
                    chromatic: NAMES
                        .iter()
                        .filter_map(|n| found.get(*n).map(|paint| (*n, *paint)))
                        .collect(),
                    foreground: fallback("foreground", if light { 236 } else { 252 }),
                    muted: fallback("muted", if light { 246 } else { 244 }),
                    background: found.get("background").copied(),
                })
            }
        };
        // Checked now so a typo shows at startup, not as a missing color.
        paints(section("colors"), name)?;
        Ok(ThemeFile {
            name: name.to_owned(),
            light,
            palette,
            colors: section("colors").cloned().unwrap_or_default(),
            segments: paints(section("segments"), name)?.into_iter().collect(),
        })
    }

    /// The theme called `name`: the user's file in `user_dir` first, then a
    /// built-in one. `dark` and `light` are no file: `Ok(None)`.
    pub fn find(name: &str, user_dir: Option<&Path>) -> Result<Option<Self>, ShellError> {
        if BASES.contains(&name) {
            return Ok(None);
        }
        if let Some(file) = user_dir.map(|dir| dir.join(format!("{name}.toml")))
            && let Ok(text) = std::fs::read_to_string(&file)
        {
            return ThemeFile::parse(name, &text).map(Some);
        }
        let Some((_, text)) = BUILTIN.iter().find(|(builtin, _)| *builtin == name) else {
            return Err(invalid(name, "not found (hzksh theme list)"));
        };
        ThemeFile::parse(name, text).map(Some)
    }
}

/// Names of the user's theme files in `dir`, sorted.
pub fn user_themes(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let is_toml = path.extension().is_some_and(|ext| ext == "toml");
            is_toml
                .then(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
                .flatten()
        })
        .collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_builtin_theme_parses() {
        for (name, text) in BUILTIN {
            let theme = ThemeFile::parse(name, text).unwrap();
            let palette = theme.palette.unwrap();
            assert!(palette.chromatic.len() >= 6, "{name}");
            assert_eq!(
                theme.light,
                name.ends_with("light") || name.ends_with("latte"),
                "{name}"
            );
        }
    }

    #[test]
    fn user_files_win_and_errors_name_the_theme() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-themes-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("dracula.toml"), "[segments]\nnode = 2\n").unwrap();
        std::fs::write(dir.join("broken.toml"), "[colors]\nok = \"green\"\n").unwrap();
        let mine = ThemeFile::find("dracula", Some(&dir)).unwrap().unwrap();
        assert_eq!(mine.segments.get("node"), Some(&Paint::Fixed(2)));
        assert!(mine.palette.is_none());
        let error = ThemeFile::find("broken", Some(&dir)).unwrap_err();
        assert!(
            error.message.contains("theme broken: ok"),
            "{}",
            error.message
        );
        assert!(ThemeFile::find("nope", Some(&dir)).is_err());
        assert!(ThemeFile::find("dark", Some(&dir)).unwrap().is_none());
        assert_eq!(user_themes(&dir), ["broken", "dracula"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
