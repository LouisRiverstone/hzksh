//! Files and folders written without surprises: whole or not at all, and
//! temporary folders nobody else could have made first.

use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// A number another user cannot guess: std seeds it from the system.
fn random() -> u64 {
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// A new folder `<name>-<random>` in the temporary directory that only
/// this user can open. Never one that was already there.
pub fn private_temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let mut tries = 0;
    loop {
        let dir = std::env::temp_dir().join(format!("{name}-{:016x}", random()));
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists && tries < 16 => {
                tries += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Writes `bytes` over `path` through a file next to it and a rename, so a
/// reader finds the old contents or the new ones, never half. A link stays
/// a link (its target is written) and the permissions are kept; a new file
/// is 0600.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = link_target(path);
    let old = std::fs::metadata(&target)
        .ok()
        .map(|meta| meta.permissions());
    let mut staged = target.clone().into_os_string();
    staged.push(format!(".tmp-{:016x}", random()));
    let staged = PathBuf::from(staged);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(old.as_ref().map_or(0o600, |old| old.mode() & 0o7777))
        .open(&staged)?;
    // The umask may have narrowed the mode: give the old one back first.
    let written = old
        .map_or(Ok(()), |old| file.set_permissions(old))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&staged, &target));
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// The file `path` leads to through its links, whether it exists or not.
fn link_target(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    // Linux itself gives up after 40 links.
    for _ in 0..40 {
        let Ok(next) = std::fs::read_link(&target) else {
            break;
        };
        target = match target.parent() {
            Some(parent) => parent.join(next),
            None => next,
        };
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_new_file_is_private_and_a_dangling_link_is_written_through() {
        let dir = private_temp_dir("hzksh-atomic").unwrap();
        let (real, link) = (dir.join("real"), dir.join("link"));
        std::os::unix::fs::symlink("real", &link).unwrap();
        write_atomic(&link, b"x").unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(&real).unwrap(), b"x");
        let mode = std::fs::metadata(&real).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
