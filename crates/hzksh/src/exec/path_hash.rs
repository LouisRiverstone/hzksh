//! Remembers where commands live, so `$PATH`
//! is not searched again on every run.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct PathCache {
    /// `$PATH` the entries were resolved against.
    path_var: String,
    entries: HashMap<String, PathBuf>,
}

pub fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn search(name: &str, path_var: &str) -> Option<PathBuf> {
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty() && !crate::wsl_path::absent(dir, name))
        .map(|dir| Path::new(dir).join(name))
        .find(|candidate| is_executable(candidate))
}

/// Every executable named `name` in `$PATH`, in search order (`type -a`).
pub fn search_all(name: &str, path_var: &str) -> Vec<PathBuf> {
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty() && !crate::wsl_path::absent(dir, name))
        .map(|dir| Path::new(dir).join(name))
        .filter(|candidate| is_executable(candidate))
        .collect()
}

impl PathCache {
    /// Remembered names and their paths (`hash`).
    pub fn entries(&self) -> impl Iterator<Item = (&String, &PathBuf)> {
        self.entries.iter()
    }

    /// Path of the executable `name`. Names with a `/` are taken relative to
    /// `cwd`. A cached entry that disappeared is searched again.
    pub fn lookup(&mut self, name: &str, path_var: &str, cwd: &Path) -> Option<PathBuf> {
        if name.contains('/') {
            let candidate = cwd.join(crate::bytes::path(name));
            return is_executable(&candidate).then_some(candidate);
        }
        if self.path_var != path_var {
            self.path_var = path_var.to_owned();
            self.entries.clear();
        }
        if let Some(found) = self.entries.get(name).filter(|path| is_executable(path)) {
            return Some(found.clone());
        }
        let found = search(name, path_var)?;
        self.entries.insert(name.to_owned(), found.clone());
        Some(found)
    }

    /// Forgets every entry (`rehash`).
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_caches_executables() {
        let mut cache = PathCache::default();
        let path = "/nonexistent:/bin:/usr/bin";
        let found = cache.lookup("sh", path, Path::new("/")).unwrap();
        assert!(found.ends_with("sh"));
        assert_eq!(cache.entries.len(), 1);
        assert!(
            cache
                .lookup("definitely-not-a-command-xyz", path, Path::new("/"))
                .is_none()
        );
    }

    #[test]
    fn path_change_resets_cache() {
        let mut cache = PathCache::default();
        cache.lookup("sh", "/bin:/usr/bin", Path::new("/"));
        assert!(cache.lookup("sh", "/nonexistent", Path::new("/")).is_none());
    }

    #[test]
    fn names_with_slash_are_relative_to_cwd() {
        let mut cache = PathCache::default();
        assert!(cache.lookup("bin/sh", "", Path::new("/")).is_some());
        assert!(cache.lookup("./sh", "", Path::new("/")).is_none());
    }
}
