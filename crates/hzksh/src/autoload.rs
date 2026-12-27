//! Shell code kept in the config directory instead of the rc file:
//! `functions/<name>.sh` is read the first time `<name>` runs, and
//! `plugins/<name>/plugin.sh` is read at startup, before `~/.hzkshrc`.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::shell::Shell;

/// The functions directory and the names in it, listed again when the
/// directory changes.
#[derive(Debug, Default)]
pub struct Functions {
    dir: Option<PathBuf>,
    listed: Option<SystemTime>,
    names: Vec<String>,
}

impl Functions {
    pub fn new(config_dir: Option<&Path>) -> Functions {
        Functions {
            dir: config_dir.map(|dir| dir.join("functions")),
            ..Functions::default()
        }
    }

    /// The file that defines `name`, if there is one.
    pub fn file(&self, name: &str) -> Option<PathBuf> {
        let plain = !name.is_empty() && !name.contains(['/', '.']);
        let file = self.dir.as_ref()?.join(format!("{name}.sh"));
        (plain && file.is_file()).then_some(file)
    }

    /// The names that can be loaded (for highlighting and completion).
    pub fn names(&mut self) -> &[String] {
        let Some(dir) = &self.dir else {
            return &self.names;
        };
        let changed = dir.metadata().and_then(|meta| meta.modified()).ok();
        if changed != self.listed {
            self.listed = changed;
            self.names = list_names(dir);
        }
        &self.names
    }
}

fn list_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            name.strip_suffix(".sh").map(str::to_owned)
        })
        .filter(|name| !name.is_empty())
        .collect();
    names.sort_unstable();
    names
}

/// Reads the file that defines `name` and says whether it did define it.
/// An error in the file is shown, and `name` stays unknown.
pub fn load_function(shell: &mut Shell, name: &str) -> bool {
    let Some(file) = shell.autoload.file(name) else {
        return false;
    };
    if let Err(error) = crate::rc::source_file(shell, &file) {
        error.print();
    }
    shell.functions.contains_key(name)
}

/// The names of the script plugins in the config directory holding
/// `config_file`, on or off: `[plugins] <name> = false` is a known plugin.
pub fn script_plugin_names(config_file: &Path) -> Vec<String> {
    let Some(dir) = config_file.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir.join("plugins")) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().join("plugin.sh").is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// The `plugin.sh` of each `plugins/<name>` in `config_dir`, in name order,
/// leaving out those turned off with `[plugins] <name> = false`.
pub fn script_plugins(shell: &Shell, config_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(config_dir.join("plugins")) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let script = entry.path().join("plugin.sh");
            script.is_file().then_some((name, script))
        })
        .filter(|(name, _)| shell.config.is_enabled(name))
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, script)| script).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn function_files_are_found_by_plain_names_only() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-autoload-{}", std::process::id())),
        );
        std::fs::create_dir_all(dir.join("functions")).unwrap();
        std::fs::write(dir.join("functions/greet.sh"), "greet(){ echo hi; }\n").unwrap();
        let mut functions = Functions::new(Some(&dir));
        assert!(functions.file("greet").is_some());
        assert!(functions.file("../functions/greet").is_none());
        assert!(functions.file("nope").is_none());
        assert_eq!(functions.names(), ["greet"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
