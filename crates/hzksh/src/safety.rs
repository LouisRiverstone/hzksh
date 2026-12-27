//! Files that run as you but someone else can change, and `PATH` entries
//! that let another user put a program where you will run it. Shown when
//! an interactive shell opens and in `hzksh doctor`.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(crate) const UNSAFE_FILES: &str = "UNSAFE_FILES";

/// One thing to fix: where, what is wrong, the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Risk {
    pub place: String,
    pub why: String,
    pub fix: String,
}

/// What the shell reads and runs as you: `~/.hzkshrc` (or the `--rcfile`),
/// the config directory, `config.toml`, and every script plugin and
/// autoloaded function, with their directories.
pub fn startup_files(rc: Option<&Path>, config_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = rc.map(Path::to_owned).into_iter().collect();
    let Some(dir) = config_dir else {
        return files;
    };
    files.push(dir.to_owned());
    files.push(dir.join("config.toml"));
    for sub in ["plugins", "functions"] {
        let sub = dir.join(sub);
        let Ok(entries) = std::fs::read_dir(&sub) else {
            continue;
        };
        files.push(sub);
        for entry in entries.flatten() {
            let path = entry.path();
            match path.is_dir() {
                true => {
                    files.push(path.join("plugin.sh"));
                    files.push(path);
                }
                false => files.push(path),
            }
        }
    }
    files
}

/// Filesystems whose permission bits are made up by the driver: Windows
/// drives under WSL (9p/drvfs), FAT, exFAT and NTFS. Their `777` means
/// nothing, so they are never reported.
#[cfg(target_os = "linux")]
const FAKE_MODES: [u64; 5] = [0x0102_1997, 0x4d44, 0x2011_bab0, 0x5346_544e, 0x6573_5546];

#[cfg(target_os = "linux")]
fn modes_are_real(path: &Path) -> bool {
    match nix::sys::statfs::statfs(path) {
        // The type is signed on glibc and unsigned on musl.
        #[allow(clippy::unnecessary_cast, clippy::cast_sign_loss)]
        Ok(fs) => !FAKE_MODES.contains(&(fs.filesystem_type().0 as u64)),
        Err(_) => true,
    }
}

/// The same on macOS, where the filesystem is known by name.
#[cfg(target_vendor = "apple")]
fn modes_are_real(path: &Path) -> bool {
    const FAKE: [&str; 5] = ["msdos", "exfat", "ntfs", "smbfs", "fusefs"];
    match nix::sys::statfs::statfs(path) {
        Ok(fs) => !FAKE.contains(&fs.filesystem_type_name()),
        Err(_) => true,
    }
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn modes_are_real(_path: &Path) -> bool {
    true
}

/// Why `meta` lets someone other than `uid` change it, if it does. A group
/// that is only yours (your primary group, `gid`) is not someone else.
pub fn writable_by_others(meta: &std::fs::Metadata, uid: u32, gid: u32) -> Option<String> {
    let mode = meta.mode();
    if meta.uid() != uid && meta.uid() != 0 {
        return Some(format!("owned by another user (uid {})", meta.uid()));
    }
    if mode & 0o002 != 0 {
        return Some("anyone can change it".to_owned());
    }
    if mode & 0o020 != 0 && meta.gid() != gid {
        return Some(format!("group {} can change it", meta.gid()));
    }
    None
}

pub fn unsafe_files(files: &[PathBuf], uid: u32, gid: u32, home: Option<&Path>) -> Vec<Risk> {
    files
        .iter()
        .filter_map(|file| {
            let meta = std::fs::symlink_metadata(file).ok()?;
            let why = writable_by_others(&meta, uid, gid).filter(|_| modes_are_real(file))?;
            let shown = crate::config_check::tilde(file, home);
            Some(Risk {
                fix: format!("chmod go-w {shown}"),
                place: shown,
                why,
            })
        })
        .collect()
}

/// `PATH` entries another user can fill: the current directory (`.`, an
/// empty entry or a relative path) and directories anyone can write to.
pub fn unsafe_path(path: &str) -> Vec<Risk> {
    let mut risks = Vec::new();
    for entry in path.split(':') {
        let shown = match entry {
            "" => "an empty entry".to_owned(),
            entry => format!("`{entry}`"),
        };
        let why = match Path::new(entry).is_absolute() {
            false => "runs programs from whatever directory you are in",
            true => match std::fs::metadata(entry) {
                Ok(meta) if meta.mode() & 0o002 != 0 && modes_are_real(Path::new(entry)) => {
                    "anyone can put programs in it"
                }
                _ => continue,
            },
        };
        risks.push(Risk {
            place: format!("PATH has {shown}"),
            why: why.to_owned(),
            fix: "take it out of PATH in ~/.hzkshrc or ~/.profile".to_owned(),
        });
    }
    risks
}

/// Every risk for this shell: its startup files and its `PATH`.
pub fn risks(shell: &crate::shell::Shell, rc: Option<&Path>) -> Vec<Risk> {
    let home = shell.var("HOME").map(PathBuf::from);
    let config_dir = crate::config::config_dir(&|name| shell.var(name));
    let files = startup_files(rc, config_dir.as_deref());
    let uid = nix::unistd::getuid().as_raw();
    let gid = nix::unistd::getgid().as_raw();
    let mut risks = unsafe_files(&files, uid, gid, home.as_deref());
    risks.extend(unsafe_path(&shell.var("PATH").unwrap_or_default()));
    risks
}

/// The warning shown when the shell opens, one risk a line.
pub fn describe(risks: &[Risk]) -> Option<String> {
    if risks.is_empty() {
        return None;
    }
    let lines: Vec<String> = risks
        .iter()
        .map(|risk| format!("  {}: {} ({})", risk.place, risk.why, risk.fix))
        .collect();
    Some(format!(
        "another user could run commands as you:\n{}",
        lines.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn temp(name: &str) -> hzksh_testdir::TempDir {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-safety-{name}-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn files_others_can_change_are_named() {
        let dir = temp("files");
        let rc = dir.join("rc");
        std::fs::write(&rc, "").unwrap();
        let (uid, gid) = (
            nix::unistd::getuid().as_raw(),
            nix::unistd::getgid().as_raw(),
        );
        std::fs::set_permissions(&rc, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(unsafe_files(std::slice::from_ref(&rc), uid, gid, None).is_empty());
        std::fs::set_permissions(&rc, std::fs::Permissions::from_mode(0o666)).unwrap();
        let risks = unsafe_files(std::slice::from_ref(&rc), uid, gid, Some(&dir));
        assert_eq!(risks.len(), 1);
        assert_eq!(risks[0].why, "anyone can change it");
        assert_eq!(risks[0].fix, "chmod go-w ~/rc");
        // Group-writable is fine when the group is the user's own.
        std::fs::set_permissions(&rc, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert!(unsafe_files(std::slice::from_ref(&rc), uid, gid, None).is_empty());
        assert_eq!(unsafe_files(&[rc], uid, gid + 1, None).len(), 1);
    }

    #[test]
    fn path_entries_others_can_fill() {
        let open = temp("open");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        let path = format!("/usr/bin:.:bin::{}", open.display());
        let places: Vec<String> = unsafe_path(&path)
            .into_iter()
            .map(|risk| risk.place)
            .collect();
        assert_eq!(
            places,
            [
                "PATH has `.`".to_owned(),
                "PATH has `bin`".to_owned(),
                "PATH has an empty entry".to_owned(),
                format!("PATH has `{}`", open.display()),
            ]
        );
        assert!(unsafe_path("/usr/bin:/bin").is_empty());
    }
}
