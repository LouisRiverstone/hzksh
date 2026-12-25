//! Files and folders written without surprises: whole or not at all, and
//! temporary folders nobody else could have made first.

use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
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
/// a link (its target is replaced) and the permissions are kept.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut staged = target.clone().into_os_string();
    staged.push(format!(".tmp-{:016x}", random()));
    let staged = PathBuf::from(staged);
    let mut file = std::fs::File::create_new(&staged)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| match std::fs::metadata(&target) {
            Ok(old) => file.set_permissions(old.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&staged, &target));
    written.inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}
