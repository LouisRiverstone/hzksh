//! The Windows folders of `$PATH` under WSL (`/mnt/c/...`) are slow to
//! read: each look costs milliseconds, and WSL adds dozens of them. Their
//! listing is kept in `~/.cache/hzksh/windows-path`, read at once and
//! refreshed in the background by each interactive session, so finding a
//! command (or that there is none) does not wait on the Windows disk.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// A folder on a Windows drive (`/mnt/c/...`).
pub fn is_windows_dir(dir: &str) -> bool {
    let Some(rest) = dir.strip_prefix("/mnt/") else {
        return false;
    };
    let drive = rest.split('/').next().unwrap_or_default();
    drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic())
}

/// Extensions Windows runs from a terminal, in the order it tries them.
pub const PROGRAM_EXTENSIONS: [&str; 4] = ["exe", "com", "bat", "cmd"];

/// A file Windows can run from a terminal.
pub fn is_program(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        PROGRAM_EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// `node` for `node.exe`; `None` when the name is not a program.
pub fn stem(name: &str) -> Option<&str> {
    name.rsplit_once('.')
        .filter(|_| is_program(name))
        .map(|(stem, _)| stem)
}

/// The files of each Windows folder.
#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    dirs: HashMap<String, HashSet<String>>,
}

impl Listing {
    /// Whether `dir` holds `name`; `None` when `dir` was not listed.
    pub fn holds(&self, dir: &str, name: &str) -> Option<bool> {
        self.dirs.get(dir).map(|names| names.contains(name))
    }

    pub fn names(&self, dir: &str) -> Option<&HashSet<String>> {
        self.dirs.get(dir)
    }

    /// Reads the Windows folders of `path_var`; a folder that cannot be
    /// read is listed empty.
    pub fn scan(path_var: &str) -> Listing {
        let dirs = path_var
            .split(':')
            .filter(|dir| is_windows_dir(dir))
            .map(|dir| {
                let names = std::fs::read_dir(dir)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter(|entry| !entry.file_type().is_ok_and(|kind| kind.is_dir()))
                            .map(|entry| entry.file_name().to_string_lossy().into_owned())
                            .collect()
                    })
                    .unwrap_or_default();
                (dir.to_owned(), names)
            })
            .collect();
        Listing { dirs }
    }

    /// One line per folder: the folder, then its files, split by NUL.
    pub fn to_text(&self) -> String {
        let mut dirs: Vec<(&String, &HashSet<String>)> = self.dirs.iter().collect();
        dirs.sort_by(|a, b| a.0.cmp(b.0));
        dirs.into_iter()
            .map(|(dir, names)| {
                let mut names: Vec<&str> = names.iter().map(String::as_str).collect();
                names.sort_unstable();
                std::iter::once(dir.as_str())
                    .chain(names)
                    .collect::<Vec<_>>()
                    .join("\0")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn from_text(text: &str) -> Listing {
        let dirs = text
            .lines()
            .filter_map(|line| {
                let mut parts = line.split('\0');
                let dir = parts.next().filter(|dir| is_windows_dir(dir))?;
                Some((
                    dir.to_owned(),
                    parts
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                ))
            })
            .collect();
        Listing { dirs }
    }
}

static LISTING: RwLock<Option<Arc<Listing>>> = RwLock::new(None);
static NOTED: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// Whether this shell runs inside WSL.
pub fn active() -> bool {
    static WSL: OnceLock<bool> = OnceLock::new();
    *WSL.get_or_init(|| crate::wsl::distro(&|name| std::env::var(name).ok()).is_some())
}

fn file() -> Option<PathBuf> {
    let cache = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    Some(cache.join("hzksh/windows-path"))
}

/// The listing in use: read from disk the first time.
pub fn current() -> Option<Arc<Listing>> {
    if !active() {
        return None;
    }
    if let Ok(listing) = LISTING.read()
        && let Some(listing) = listing.as_ref()
    {
        return Some(Arc::clone(listing));
    }
    let text = std::fs::read_to_string(file()?).ok()?;
    let listing = Arc::new(Listing::from_text(&text));
    if let Ok(mut slot) = LISTING.write() {
        slot.get_or_insert_with(|| Arc::clone(&listing));
    }
    Some(listing)
}

/// Reads the Windows folders again and keeps the result, on disk too.
pub fn rescan(path_var: &str) -> Option<Arc<Listing>> {
    if !active() {
        return None;
    }
    let listing = Arc::new(Listing::scan(path_var));
    if let Some(file) = file() {
        let _ = file.parent().map(std::fs::create_dir_all);
        let part = file.with_extension("part");
        if std::fs::write(&part, listing.to_text()).is_ok() {
            let _ = std::fs::rename(&part, &file);
        }
    }
    if let Ok(mut slot) = LISTING.write() {
        *slot = Some(Arc::clone(&listing));
    }
    Some(listing)
}

/// Whether looking for `name` in `dir` can be skipped: a Windows folder
/// whose listing says it is not there.
pub fn absent(dir: &str, name: &str) -> bool {
    is_windows_dir(dir) && current().is_some_and(|listing| listing.holds(dir, name) == Some(false))
}

/// True the first time `name` is asked about in this session.
pub fn first_time(name: &str) -> bool {
    let Ok(mut noted) = NOTED.lock() else {
        return false;
    };
    noted
        .get_or_insert_with(HashSet::new)
        .insert(name.to_owned())
}

/// Commands a Windows folder gives that an earlier Windows folder in
/// `path_var` puts before a Linux one of the same name: `(name, windows
/// path, linux path)`.
pub fn shadowed(
    path_var: &str,
    listing: &Listing,
    linux_has: &dyn Fn(&str, &str) -> bool,
) -> Vec<(String, String, String)> {
    let dirs: Vec<&str> = path_var.split(':').filter(|dir| !dir.is_empty()).collect();
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (at, dir) in dirs.iter().enumerate() {
        let Some(names) = listing.names(dir) else {
            continue;
        };
        let mut sorted: Vec<&String> = names.iter().filter(|name| !seen.contains(*name)).collect();
        sorted.sort();
        for name in sorted {
            let later = dirs[at + 1..]
                .iter()
                .find(|later| !is_windows_dir(later) && linux_has(later, name));
            if let Some(later) = later {
                found.push((
                    name.clone(),
                    format!("{dir}/{name}"),
                    format!("{later}/{name}"),
                ));
            }
        }
        seen.extend(names.iter().cloned());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(dirs: &[(&str, &[&str])]) -> Listing {
        Listing {
            dirs: dirs
                .iter()
                .map(|(dir, names)| {
                    (
                        (*dir).to_owned(),
                        names.iter().map(|name| (*name).to_owned()).collect(),
                    )
                })
                .collect(),
        }
    }

    #[test]
    fn programs_and_folders_are_told_apart() {
        assert!(is_windows_dir("/mnt/c/Windows/System32"));
        assert!(!is_windows_dir("/mnt/data/bin"));
        assert!(is_program("SETUP.CMD"));
        assert!(!is_program("hvsocket.dll"));
        assert_eq!(stem("node.exe"), Some("node"));
        assert_eq!(stem("notes.txt"), None);
    }

    #[test]
    fn the_listing_survives_the_disk() {
        let before = listing(&[
            ("/mnt/c/Windows", &["notepad.exe", "explorer.exe"]),
            ("/mnt/c/empty", &[]),
        ]);
        let after = Listing::from_text(&before.to_text());
        assert_eq!(after, before);
        assert_eq!(after.holds("/mnt/c/Windows", "notepad.exe"), Some(true));
        assert_eq!(after.holds("/mnt/c/Windows", "vim"), Some(false));
        assert_eq!(after.holds("/mnt/d/other", "vim"), None);
    }

    #[test]
    fn a_windows_command_before_a_linux_one_is_reported() {
        let windows = listing(&[("/mnt/c/Docker/bin", &["docker", "docker.exe"])]);
        let linux_has = |dir: &str, name: &str| dir == "/usr/bin" && name == "docker";
        let found = shadowed("/mnt/c/Docker/bin:/usr/bin", &windows, &linux_has);
        assert_eq!(
            found,
            [(
                "docker".to_owned(),
                "/mnt/c/Docker/bin/docker".to_owned(),
                "/usr/bin/docker".to_owned()
            )]
        );
        assert!(shadowed("/usr/bin:/mnt/c/Docker/bin", &windows, &linux_has).is_empty());
    }
}
