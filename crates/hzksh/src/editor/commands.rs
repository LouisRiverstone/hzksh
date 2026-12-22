//! Index of runnable command names, used to color the command word while
//! typing. `$PATH` is scanned in a background thread so startup never waits
//! on slow directories (e.g. `/mnt/c` on WSL).

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, RwLock};

use crate::exec::path_hash::is_executable;
use crate::shell::Shell;

#[derive(Debug, Default)]
struct Index {
    /// Builtins, aliases, plugin commands.
    shell: HashSet<String>,
    /// Files found in `$PATH`; `None` until the first scan finishes.
    path: Option<HashSet<String>>,
    path_var: String,
}

/// Shared between the REPL (writer) and the highlighter (reader).
#[derive(Debug, Clone, Default)]
pub struct CommandIndex {
    inner: Arc<RwLock<Index>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Known {
    Yes,
    No,
    /// `$PATH` not scanned yet: do not flag the word as an error.
    Unknown,
}

pub(crate) fn scan(path_var: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let windows = is_windows_drive(dir);
        // Every non-directory entry counts, the
        // executable bit is checked only when the command runs.
        for entry in entries.flatten() {
            let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_dir && (!windows || has_windows_program_extension(&name)) {
                names.insert(name);
            }
        }
    }
    names
}

/// A Windows drive mounted under WSL (`/mnt/c/...`): every file there has
/// the executable bit, so libraries, images and data would be offered as
/// commands.
fn is_windows_drive(dir: &str) -> bool {
    let Some(rest) = dir.strip_prefix("/mnt/") else {
        return false;
    };
    let drive = rest.split('/').next().unwrap_or_default();
    drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic())
}

/// Files Windows can run from a terminal.
fn has_windows_program_extension(name: &str) -> bool {
    let Some((_, extension)) = name.rsplit_once('.') else {
        return false;
    };
    ["exe", "com", "bat", "cmd"]
        .iter()
        .any(|known| extension.eq_ignore_ascii_case(known))
}

impl CommandIndex {
    /// Refreshes names owned by the shell and rescans `$PATH` in the
    /// background when it changed.
    pub fn refresh(&self, shell: &mut Shell) {
        let mut names: HashSet<String> = shell.builtins.keys().map(|k| (*k).to_owned()).collect();
        names.extend(shell.autoload.names().iter().cloned());
        names.extend(shell.aliases.keys().cloned());
        names.extend(shell.plugins.registry.commands.keys().cloned());
        names.extend(shell.functions.keys().cloned());
        let path_var = shell.vars.get("PATH").unwrap_or_default().to_owned();
        let Ok(mut index) = self.inner.write() else {
            return;
        };
        index.shell = names;
        if index.path_var == path_var {
            return;
        }
        index.path_var.clone_from(&path_var);
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || {
            let found = scan(&path_var);
            let Ok(mut index) = inner.write() else {
                return;
            };
            if index.path_var == path_var {
                index.path = Some(found);
            }
        });
    }

    pub fn knows(&self, name: &str, cwd: &Path) -> Known {
        if name.contains('/') {
            let path = cwd.join(name);
            let runnable = is_executable(&path) || path.is_dir();
            return if runnable { Known::Yes } else { Known::No };
        }
        let Ok(index) = self.inner.read() else {
            return Known::Unknown;
        };
        if index.shell.contains(name) {
            return Known::Yes;
        }
        match &index.path {
            Some(path) if path.contains(name) => Known::Yes,
            Some(_) if cwd.join(name).is_dir() => Known::Yes,
            Some(_) => Known::No,
            None => Known::Unknown,
        }
    }

    /// Every known command name.
    pub fn all(&self) -> Vec<String> {
        self.matching("")
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// Every known command name starting with `prefix`; `true` when it
    /// belongs to the shell (builtin, alias, plugin) rather than `$PATH`.
    pub fn matching(&self, prefix: &str) -> Vec<(String, bool)> {
        let Ok(index) = self.inner.read() else {
            return Vec::new();
        };
        let shell = index
            .shell
            .iter()
            .filter(|n| n.starts_with(prefix))
            .map(|n| (n.clone(), true));
        let path = index
            .path
            .iter()
            .flatten()
            .filter(|n| n.starts_with(prefix) && !index.shell.contains(*n))
            .map(|n| (n.clone(), false));
        shell.chain(path).collect()
    }

    #[cfg(test)]
    pub fn with_names(names: &[&str]) -> Self {
        let index = Index {
            shell: names.iter().map(|n| (*n).to_owned()).collect(),
            path: Some(HashSet::new()),
            path_var: String::new(),
        };
        Self {
            inner: Arc::new(RwLock::new(index)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_drives_offer_only_programs() {
        assert!(is_windows_drive("/mnt/c/Windows/System32"));
        assert!(is_windows_drive("/mnt/d"));
        assert!(!is_windows_drive("/mnt/data/bin"));
        assert!(!is_windows_drive("/usr/bin"));
        assert!(has_windows_program_extension("notepad.exe"));
        assert!(has_windows_program_extension("SETUP.CMD"));
        assert!(!has_windows_program_extension("hvsocket.dll"));
        assert!(!has_windows_program_extension("@AppHelpToast.png"));
        assert!(!has_windows_program_extension("5E37410B-D6F1-471D-AE27"));
    }
}
