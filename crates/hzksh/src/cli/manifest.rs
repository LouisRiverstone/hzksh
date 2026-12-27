//! `plugins.toml`: the user's plugin crates compiled in by `hzksh rebuild`.
//!
//! ```toml
//! [plugins.hello]
//! path = "/home/me/hzk/hello"
//!
//! [plugins.weather]
//! git = "https://github.com/me/hzk-weather"
//! branch = "main"
//! ```

use std::path::Path;

use crate::ShellError;

pub const PLUGIN_EXISTS: &str = "PLUGIN_EXISTS";
pub const PLUGIN_NOT_FOUND: &str = "PLUGIN_NOT_FOUND";
pub const PLUGIN_INVALID: &str = "PLUGIN_INVALID";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Path(String),
    Git {
        url: String,
        reference: Option<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Dependency name in the build project: the crate's name in Rust code.
    pub name: String,
    /// Cargo package name, when `--name` gave the dependency another one.
    pub package: Option<String>,
    pub origin: Origin,
}

impl Entry {
    /// The crate's name in Rust code.
    pub fn ident(&self) -> String {
        self.name.replace('-', "_")
    }

    /// The name Cargo and Cargo.lock know the crate by.
    pub fn package(&self) -> &str {
        self.package.as_deref().unwrap_or(&self.name)
    }

    pub fn dependency(&self) -> String {
        let spec = match &self.origin {
            Origin::Path(path) => format!("{{ path = {path:?} }}"),
            Origin::Git {
                url,
                reference: None,
            } => format!("{{ git = {url:?} }}"),
            Origin::Git {
                url,
                reference: Some((kind, value)),
            } => {
                format!("{{ git = {url:?}, {kind} = {value:?} }}")
            }
        };
        match &self.package {
            Some(package) => spec.replacen('{', &format!("{{ package = {package:?},"), 1),
            None => spec,
        }
    }
}

pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn invalid(file: &Path, message: impl std::fmt::Display) -> ShellError {
    ShellError::new(PLUGIN_INVALID, format!("{}: {message}", file.display()))
}

pub fn load(file: &Path) -> Result<Vec<Entry>, ShellError> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return Ok(Vec::new());
    };
    let table: toml::Table = text.parse().map_err(|e| invalid(file, e))?;
    let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for (name, spec) in plugins {
        if !valid_name(name) {
            return Err(invalid(file, format!("bad plugin name {name:?}")));
        }
        let field = |key: &str| {
            spec.get(key)
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        };
        let origin = match (field("path"), field("git")) {
            (Some(path), None) => Origin::Path(path),
            (None, Some(url)) => {
                let reference = ["branch", "tag", "rev"]
                    .iter()
                    .find_map(|kind| field(kind).map(|v| ((*kind).to_owned(), v)));
                Origin::Git { url, reference }
            }
            _ => {
                return Err(invalid(
                    file,
                    format!("{name}: needs exactly one of path or git"),
                ));
            }
        };
        entries.push(Entry {
            name: name.clone(),
            package: field("package"),
            origin,
        });
    }
    Ok(entries)
}

pub fn save(file: &Path, entries: &[Entry]) -> Result<(), ShellError> {
    let mut plugins = toml::Table::new();
    for entry in entries {
        let mut spec = toml::Table::new();
        match &entry.origin {
            Origin::Path(path) => {
                spec.insert("path".into(), path.clone().into());
            }
            Origin::Git { url, reference } => {
                spec.insert("git".into(), url.clone().into());
                if let Some((kind, value)) = reference {
                    spec.insert(kind.clone(), value.clone().into());
                }
            }
        }
        if let Some(package) = &entry.package {
            spec.insert("package".into(), package.clone().into());
        }
        plugins.insert(entry.name.clone(), spec.into());
    }
    let mut root = toml::Table::new();
    root.insert("plugins".into(), plugins.into());
    let text = format!(
        "# Plugin crates compiled into hzksh by `hzksh rebuild`.\n\n{}",
        root
    );
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| invalid(file, e))?;
    }
    let tmp = file.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| invalid(file, e))?;
    std::fs::rename(&tmp, file).map_err(|e| invalid(file, e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_path_and_git_entries() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-manifest-{}", std::process::id())),
        );
        let file = dir.join("plugins.toml");
        let entries = vec![
            Entry {
                name: "hello".into(),
                package: None,
                origin: Origin::Path("/p/hello".into()),
            },
            Entry {
                name: "hzk-weather".into(),
                package: None,
                origin: Origin::Git {
                    url: "https://x/w".into(),
                    reference: Some(("tag".into(), "v1".into())),
                },
            },
        ];
        save(&file, &entries).unwrap();
        assert_eq!(load(&file).unwrap(), entries);
        assert_eq!(entries[1].ident(), "hzk_weather");
        assert_eq!(
            entries[1].dependency(),
            r#"{ git = "https://x/w", tag = "v1" }"#
        );
        std::fs::remove_dir_all(dir).unwrap();
        assert!(
            load(Path::new("/nonexistent/plugins.toml"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_bad_entries() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-manifest-bad-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plugins.toml");
        std::fs::write(&file, "[plugins.x]\npath = \"a\"\ngit = \"b\"\n").unwrap();
        assert_eq!(load(&file).unwrap_err().code, PLUGIN_INVALID);
        std::fs::write(&file, "[plugins.\"bad name\"]\npath = \"a\"\n").unwrap();
        assert_eq!(load(&file).unwrap_err().code, PLUGIN_INVALID);
        std::fs::remove_dir_all(dir).unwrap();
        assert!(valid_name("my-plugin_2") && !valid_name("2x") && !valid_name("a/b"));
    }
}
