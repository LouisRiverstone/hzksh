//! `hzksh theme export|import` and `hzksh design export|import`: the look
//! in one file to pass around. A theme file holds the palette and colors
//! (your `[colors]` changes included); a design file holds the `[prompt]`
//! keys that draw the shapes.

use std::path::Path;

use toml::Value;

use super::Env;
use super::config::{save, set_in};
use crate::ShellError;
use crate::config::Config;
use crate::theme::{BASES, BUILTIN, ThemeFile};

/// The `[prompt]` keys that make a design (not the segments in it).
pub const DESIGN_KEYS: [&str; 13] = [
    "design",
    "style",
    "blocks",
    "separator",
    "head",
    "tail",
    "lines",
    "line1_prefix",
    "line2_prefix",
    "fill",
    "joiner",
    "brackets",
    "right_side",
];

fn refused(message: impl Into<String>) -> ShellError {
    ShellError::new("CONFIG_REFUSED", message)
}

fn io(error: std::io::Error) -> ShellError {
    ShellError::new("CONFIG_IO", error.to_string())
}

fn config(env: &Env) -> Config {
    Config::load(&env.config_dir.join("config.toml")).0
}

/// A name a theme file can have: letters, digits, `-` and `_`.
pub fn theme_name(text: &str) -> Option<String> {
    let name: String = text
        .chars()
        .map(|c| c.to_ascii_lowercase())
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_matches('-').to_owned();
    (!name.is_empty()).then_some(name)
}

/// The source of theme `name`: the user's file, a built-in one, or just
/// its base for `dark` and `light`.
fn theme_source(name: &str, themes: &Path) -> Result<String, ShellError> {
    if BASES.contains(&name) {
        return Ok(format!("base = {name:?}\n"));
    }
    if let Ok(text) = std::fs::read_to_string(themes.join(format!("{name}.toml"))) {
        return Ok(text);
    }
    BUILTIN
        .iter()
        .find(|(builtin, _)| *builtin == name)
        .map(|(_, text)| (*text).to_owned())
        .ok_or_else(|| refused(format!("theme {name}: not found (hzksh theme list)")))
}

/// `theme` with `[colors]` changes from config.toml (all but `theme`) and
/// `[colors.segments]` written into its `[colors]` and `[segments]`.
pub fn with_overrides(theme: &str, colors: Option<&toml::Table>) -> Result<String, ShellError> {
    let mut table: toml::Table = theme
        .parse()
        .map_err(|error: toml::de::Error| refused(format!("theme file: {}", error.message())))?;
    let Some(colors) = colors else {
        return Ok(theme.to_owned());
    };
    let mut changed = false;
    for (key, value) in colors {
        match (key.as_str(), value) {
            ("theme", _) => {}
            ("segments", Value::Table(segments)) => {
                let target = table
                    .entry("segments")
                    .or_insert_with(|| Value::Table(Default::default()));
                if let Value::Table(target) = target {
                    target.extend(segments.clone());
                    changed |= !segments.is_empty();
                }
            }
            (_, value) => {
                let target = table
                    .entry("colors")
                    .or_insert_with(|| Value::Table(Default::default()));
                if let Value::Table(target) = target {
                    target.insert(key.clone(), value.clone());
                    changed = true;
                }
            }
        }
    }
    match changed {
        // Comments of the theme are lost once values are merged in.
        true => toml::to_string(&table).map_err(|error| refused(error.to_string())),
        false => Ok(theme.to_owned()),
    }
}

/// `hzksh theme export [NAME]`: the theme as one file on stdout. The
/// current theme carries your `[colors]` changes too.
pub fn theme_export(args: &[String], env: &Env) -> Result<(), ShellError> {
    let config = config(env);
    let colors = config.section("colors");
    let current = colors
        .and_then(|colors| colors.get("theme"))
        .and_then(Value::as_str)
        .unwrap_or("dark")
        .to_owned();
    let name = args.first().cloned().unwrap_or_else(|| current.clone());
    let source = theme_source(&name, &env.config_dir.join("themes"))?;
    let text = match name == current {
        true => with_overrides(&source, colors)?,
        false => source,
    };
    ThemeFile::parse(&name, &text)?;
    print!("# hzksh theme {name}. Install with: hzksh theme import FILE\n{text}");
    Ok(())
}

/// `hzksh theme import FILE [NAME] [--force]`: checks the theme, saves it
/// in `~/.config/hzksh/themes/` and makes it the current one.
pub fn theme_import(args: &[String], env: &Env) -> Result<(), ShellError> {
    let force = args.iter().any(|arg| arg == "--force");
    let words: Vec<&String> = args.iter().filter(|arg| *arg != "--force").collect();
    let Some(file) = words.first() else {
        return Err(refused("usage: hzksh theme import FILE [NAME] [--force]"));
    };
    let text =
        std::fs::read_to_string(file).map_err(|error| refused(format!("{file}: {error}")))?;
    let stem = Path::new(file.as_str())
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned());
    let name = words
        .get(1)
        .map(|name| name.to_string())
        .or(stem)
        .as_deref()
        .and_then(theme_name)
        .ok_or_else(|| {
            refused(format!(
                "{file}: give the theme a name: hzksh theme import {file} NAME"
            ))
        })?;
    if BASES.contains(&name.as_str()) {
        return Err(refused(format!(
            "{name} is a base theme; give it another name"
        )));
    }
    ThemeFile::parse(&name, &text)?;
    let themes = env.config_dir.join("themes");
    let target = themes.join(format!("{name}.toml"));
    if let Ok(old) = std::fs::read_to_string(&target)
        && old != text
        && !force
    {
        return Err(refused(format!(
            "you already have a theme {name}; add --force to replace it, or give another name"
        )));
    }
    std::fs::create_dir_all(&themes).map_err(io)?;
    std::fs::write(&target, &text).map_err(io)?;
    use_setting(env, "colors", "theme", &Value::String(name.clone()))?;
    println!(
        "theme {name} saved in {} and in use; `reload` shows it",
        target.display()
    );
    Ok(())
}

/// Sets one key of config.toml, keeping comments and a `.bak`.
fn use_setting(env: &Env, section: &str, key: &str, value: &Value) -> Result<(), ShellError> {
    let path = env.config_dir.join("config.toml");
    let source = std::fs::read_to_string(&path).unwrap_or_default();
    let (text, _) = set_in(&source, section, key, value);
    save(&path, &text)
}

/// The `[prompt]` keys of `table` that make the design, as TOML lines.
pub fn design_lines(prompt: Option<&toml::Table>) -> Vec<String> {
    let Some(prompt) = prompt else {
        return Vec::new();
    };
    DESIGN_KEYS
        .iter()
        .filter_map(|key| prompt.get(*key).map(|value| format!("{key} = {value}")))
        .collect()
}

/// `hzksh design export`: the design keys of your `[prompt]`.
pub fn design_export(env: &Env) -> Result<(), ShellError> {
    let config = config(env);
    let mut lines = design_lines(config.section("prompt"));
    if lines.is_empty() {
        lines.push("design = \"lean\"".to_owned());
    }
    print!(
        "# hzksh prompt design. Install with: hzksh design import FILE\n[prompt]\n{}\n",
        lines.join("\n")
    );
    Ok(())
}

/// `hzksh design import FILE`: writes the design keys of the file's
/// `[prompt]` into config.toml; the segments you chose stay.
pub fn design_import(args: &[String], env: &Env) -> Result<(), ShellError> {
    let Some(file) = args.first() else {
        return Err(refused("usage: hzksh design import FILE"));
    };
    let text =
        std::fs::read_to_string(file).map_err(|error| refused(format!("{file}: {error}")))?;
    let table: toml::Table = text
        .parse()
        .map_err(|error: toml::de::Error| refused(format!("{file}: {}", error.message())))?;
    let prompt = table.get("prompt").and_then(Value::as_table);
    let keys: Vec<(&str, &Value)> = DESIGN_KEYS
        .iter()
        .filter_map(|key| {
            prompt
                .and_then(|prompt| prompt.get(*key))
                .map(|value| (*key, value))
        })
        .collect();
    if keys.is_empty() {
        return Err(refused(format!(
            "{file}: no design in it (a [prompt] with design, blocks, separator…)"
        )));
    }
    let path = env.config_dir.join("config.toml");
    let mut source = std::fs::read_to_string(&path).unwrap_or_default();
    for (key, value) in &keys {
        source = set_in(&source, "prompt", key, value).0;
    }
    // Refused before saving when the shell could not use it.
    let config = Config::parse(&source)?;
    let problems: Vec<String> = config
        .problems(&[], &[])
        .into_iter()
        // Only the keys written here: the segment lists are not checked
        // without the plugins.
        .filter(|problem| {
            keys.iter()
                .any(|(key, _)| problem.message.contains(&format!("`prompt.{key}`")))
        })
        .map(|problem| problem.message)
        .collect();
    if !problems.is_empty() {
        return Err(refused(format!("{file}: {}", problems.join("; "))));
    }
    save(&path, &source)?;
    let names: Vec<&str> = keys.iter().map(|(key, _)| *key).collect();
    println!("design set ({}); `reload` shows it", names.join(", "));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_overrides() {
        assert_eq!(theme_name("My Theme!").as_deref(), Some("my-theme"));
        assert_eq!(theme_name("--"), None);
        let theme = "base = \"dark\"\n[palette]\nred = \"#ff0000\"\n";
        let colors: toml::Table = "theme = \"x\"\nkeyword = 99\n[segments]\nnode = 70\n"
            .parse()
            .unwrap();
        let merged: toml::Table = with_overrides(theme, Some(&colors))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(merged["colors"]["keyword"].as_integer(), Some(99));
        assert_eq!(merged["segments"]["node"].as_integer(), Some(70));
        assert!(merged["colors"].get("theme").is_none());
        assert_eq!(with_overrides(theme, None).unwrap(), theme);
    }

    #[test]
    fn design_keys_only() {
        let prompt: toml::Table = "design = \"pills\"\nleft = [\"dir\"]\nlines = 1\n"
            .parse()
            .unwrap();
        assert_eq!(
            design_lines(Some(&prompt)),
            ["design = \"pills\"", "lines = 1"]
        );
    }
}
