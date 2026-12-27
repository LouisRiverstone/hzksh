//! Temporary paths for the hzksh tests, removed when the guard is dropped,
//! even when the test fails.
//!
//! ```
//! let dir = hzksh_testdir::TempDir::new("example");
//! std::fs::write(dir.join("file"), "x").unwrap();
//! assert!(dir.join("file").exists());
//! let path = dir.to_path_buf();
//! drop(dir);
//! assert!(!path.exists());
//! ```

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A path under the temp dir that is removed (file or directory, with
/// everything in it) when this value is dropped. It derefs to [`Path`].
#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// An empty directory `hzksh-<name>-<pid>` in the temp dir. What a
    /// previous run left there is removed first.
    pub fn new(name: impl AsRef<OsStr>) -> TempDir {
        let mut file = std::ffi::OsString::from("hzksh-");
        file.push(name);
        file.push(format!("-{}", std::process::id()));
        let guard = TempDir::at(std::env::temp_dir().join(file));
        let _ = std::fs::create_dir_all(&guard.path);
        guard
    }

    /// Removes `path` when dropped, and what a previous run left there now.
    /// Creates nothing: for a file, or a directory the test makes itself.
    pub fn at(path: impl Into<PathBuf>) -> TempDir {
        let guard = TempDir { path: path.into() };
        guard.remove();
        guard
    }

    /// The path, owned.
    pub fn to_path_buf(&self) -> PathBuf {
        self.path.clone()
    }

    fn remove(&self) {
        if std::fs::remove_dir_all(&self.path).is_err() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        self.remove();
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<OsStr> for TempDir {
    fn as_ref(&self) -> &OsStr {
        self.path.as_os_str()
    }
}

impl PartialEq<TempDir> for PathBuf {
    fn eq(&self, other: &TempDir) -> bool {
        *self == other.path
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::TempDir;

    #[test]
    fn a_file_is_removed_too() {
        let file = TempDir::at(
            std::env::temp_dir().join(format!("hzksh-testdir-file-{}", std::process::id())),
        );
        std::fs::write(&*file, "x").unwrap();
        let path = file.to_path_buf();
        drop(file);
        assert!(!path.exists());
    }

    #[test]
    fn what_a_previous_run_left_is_gone() {
        let first = TempDir::new("testdir-again");
        std::fs::write(first.join("old"), "x").unwrap();
        std::mem::forget(first);
        let again = TempDir::new("testdir-again");
        assert!(again.is_dir());
        assert!(!again.join("old").exists());
    }
}
