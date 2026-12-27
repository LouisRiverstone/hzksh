//! Index of runnable command names, used to color the command word while
//! typing. `$PATH` is scanned in a background thread so startup never waits
//! on slow directories (e.g. `/mnt/c` on WSL).

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::SystemTime;

use crate::exec::path_hash::is_executable;
use crate::shell::Shell;

#[derive(Debug, Default)]
struct Index {
    /// Builtins, aliases, plugin commands.
    shell: HashSet<String>,
    /// Files found in `$PATH`; `None` until the first scan finishes.
    path: Option<HashSet<String>>,
    /// Programs in the Windows folders of `$PATH` (WSL), kept apart: they
    /// come after the others and hide behind a Linux command of their name.
    windows: HashSet<String>,
    path_var: String,
    /// When each folder of `path_var` last changed, as of the last scan.
    stamps: Vec<Option<SystemTime>>,
}

/// Modification times of the `$PATH` folders: a program installed or removed
/// changes one. Windows folders are left out, a stat there is slow.
fn stamps(path_var: &str) -> Vec<Option<SystemTime>> {
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty() && !crate::wsl_path::is_windows_dir(dir))
        .map(|dir| std::fs::metadata(dir).and_then(|m| m.modified()).ok())
        .collect()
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

/// Where a command name comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    /// Builtin, alias, function, plugin command.
    Shell,
    Path,
    /// A Windows folder of `$PATH`.
    Windows,
}

/// Names in `$PATH`: Linux folders, then the programs of Windows folders
/// (from their listing when there is one).
pub(crate) fn scan_split(path_var: &str) -> (HashSet<String>, HashSet<String>) {
    let listing = crate::wsl_path::current();
    let mut linux = HashSet::new();
    let mut windows = HashSet::new();
    for dir in path_var.split(':').filter(|d| !d.is_empty()) {
        if crate::wsl_path::is_windows_dir(dir) {
            // Every file there has the executable bit: only programs count.
            match listing.as_ref().and_then(|listing| listing.names(dir)) {
                Some(names) => windows.extend(
                    names
                        .iter()
                        .filter(|name| crate::wsl_path::is_program(name))
                        .cloned(),
                ),
                None => windows.extend(
                    read_names(dir)
                        .into_iter()
                        .filter(|name| crate::wsl_path::is_program(name)),
                ),
            }
            continue;
        }
        // Every non-directory entry counts, the executable bit is checked
        // only when the command runs.
        linux.extend(read_names(dir));
    }
    (linux, windows)
}

fn read_names(dir: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| !entry.file_type().is_ok_and(|t| t.is_dir()))
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect()
}

/// Whether a Windows program shows for `typed`: when an extension is
/// being typed, or when no other command has its name without one.
fn windows_shows(name: &str, typed: &str, others: &dyn Fn(&str) -> bool) -> bool {
    typed.contains('.') || crate::wsl_path::stem(name).is_none_or(|stem| !others(stem))
}

/// Every command name in `$PATH`, for "did you mean": Windows programs
/// only where Linux has nothing of their name.
pub(crate) fn scan(path_var: &str) -> HashSet<String> {
    let (mut linux, windows) = scan_split(path_var);
    let shown: Vec<String> = windows
        .into_iter()
        .filter(|name| windows_shows(name, "", &|stem| linux.contains(stem)))
        .collect();
    linux.extend(shown);
    linux
}

impl CommandIndex {
    /// Refreshes names owned by the shell and rescans `$PATH` in the
    /// background when it, or one of its folders, changed.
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
        drop(index);
        self.scan_changed(path_var);
    }

    fn scan_changed(&self, path_var: String) {
        let stamps = stamps(&path_var);
        let Ok(mut index) = self.inner.write() else {
            return;
        };
        if index.path_var == path_var && index.stamps == stamps {
            return;
        }
        index.path_var.clone_from(&path_var);
        index.stamps = stamps;
        drop(index);
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || {
            let store = |(linux, windows): (HashSet<String>, HashSet<String>)| {
                let Ok(mut index) = inner.write() else {
                    return;
                };
                if index.path_var == path_var {
                    index.path = Some(linux);
                    index.windows = windows;
                }
            };
            // From the kept listing first, then from the Windows disk.
            store(scan_split(&path_var));
            if crate::wsl_path::rescan(&path_var).is_some() {
                store(scan_split(&path_var));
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
        // `notepad` runs `notepad.exe` when Linux has no `notepad`.
        let windows = index.windows.contains(name)
            || (!name.contains('.')
                && crate::wsl_path::PROGRAM_EXTENSIONS
                    .iter()
                    .any(|extension| index.windows.contains(&format!("{name}.{extension}"))));
        match &index.path {
            Some(path) if path.contains(name) || windows => Known::Yes,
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

    /// Every known command name starting with `prefix`, with where it
    /// comes from: the shell's own, `$PATH`, then Windows programs (those
    /// only when `prefix` types an extension or Linux has no command of
    /// their name).
    pub fn matching(&self, prefix: &str) -> Vec<(String, Origin)> {
        self.offered(prefix, prefix)
    }

    /// Every known command name, for Tab to rank against `typed`: the
    /// Windows programs that `typed` asks for, as [`CommandIndex::matching`].
    pub fn candidates(&self, typed: &str) -> Vec<(String, Origin)> {
        self.offered("", typed)
    }

    fn offered(&self, prefix: &str, typed: &str) -> Vec<(String, Origin)> {
        let Ok(index) = self.inner.read() else {
            return Vec::new();
        };
        let empty = HashSet::new();
        let path = index.path.as_ref().unwrap_or(&empty);
        let others = |stem: &str| index.shell.contains(stem) || path.contains(stem);
        let shell = index
            .shell
            .iter()
            .filter(|n| n.starts_with(prefix))
            .map(|n| (n.clone(), Origin::Shell));
        let linux = path
            .iter()
            .filter(|n| n.starts_with(prefix) && !index.shell.contains(*n))
            .map(|n| (n.clone(), Origin::Path));
        let windows = index
            .windows
            .iter()
            .filter(|n| n.starts_with(prefix) && !others(n) && windows_shows(n, typed, &others))
            .map(|n| (n.clone(), Origin::Windows));
        shell.chain(linux).chain(windows).collect()
    }

    #[cfg(test)]
    pub fn with_names(names: &[&str]) -> Self {
        let index = Index {
            shell: names.iter().map(|n| (*n).to_owned()).collect(),
            path: Some(HashSet::new()),
            windows: HashSet::new(),
            path_var: String::new(),
            stamps: Vec::new(),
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
    fn windows_programs_come_last_and_step_aside() {
        let index = CommandIndex::with_names(&["cd"]);
        if let Ok(mut inner) = index.inner.write() {
            inner.path = Some(["node".to_owned(), "nohup".to_owned()].into());
            inner.windows = [
                "node.exe".to_owned(),
                "nodevars.bat".to_owned(),
                "notepad.exe".to_owned(),
            ]
            .into();
        }
        let mut found = index.matching("no");
        found.sort_by(|a, b| (a.1, &a.0).cmp(&(b.1, &b.0)));
        let names: Vec<(&str, Origin)> = found
            .iter()
            .map(|(name, origin)| (name.as_str(), *origin))
            .collect();
        // `node.exe` steps aside for Linux `node`.
        assert_eq!(
            names,
            [
                ("node", Origin::Path),
                ("nohup", Origin::Path),
                ("nodevars.bat", Origin::Windows),
                ("notepad.exe", Origin::Windows)
            ]
        );
        // Typing the extension asks for it.
        assert!(
            index
                .matching("node.")
                .iter()
                .any(|(name, _)| name == "node.exe")
        );
        // `notepad` runs `notepad.exe`.
        assert_eq!(index.knows("notepad", Path::new("/")), Known::Yes);
        assert_eq!(index.knows("nothing", Path::new("/")), Known::No);
    }

    #[test]
    fn a_program_installed_later_is_found_without_a_new_path() {
        use std::time::{Duration, Instant};
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-installed-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        // An old stamp, so the new file surely changes it.
        std::fs::File::open(&dir)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH)
            .unwrap();
        let path = dir.to_string_lossy().into_owned();
        let index = CommandIndex::default();
        let wait = |name: &str, wanted: Known| {
            let end = Instant::now() + Duration::from_secs(5);
            while index.knows(name, Path::new("/")) != wanted {
                assert!(Instant::now() < end, "{name} is not {wanted:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        index.scan_changed(path.clone());
        wait("zz-installed", Known::No);
        std::fs::write(dir.join("zz-installed"), "").unwrap();
        index.scan_changed(path);
        wait("zz-installed", Known::Yes);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
