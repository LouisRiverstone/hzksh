//! Where hzksh keeps its files. `HZKSH_CONFIG_HOME` and `HZKSH_DATA_HOME`
//! move only hzksh's own (`hzksh ssh` keeps them in a cache folder on the
//! host), so the XDG folders other programs read stay where they are.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The character standing for the raw byte `b` (`b` >= 0x80) in the shell's
/// text is `RAW_BASE + b`.
pub const RAW_BASE: u32 = 0x10_FF00;

/// The byte `c` stands for, when it is one of the raw characters.
pub fn raw_byte(c: char) -> Option<u8> {
    let code = u32::from(c);
    (RAW_BASE + 0x80..=RAW_BASE + 0xff)
        .contains(&code)
        .then(|| (code - RAW_BASE) as u8)
}

/// A file name from shell text: raw characters turn back into their bytes.
/// Use it for any path built from a variable's value.
pub fn from_text(text: &str) -> PathBuf {
    let mut out = Vec::with_capacity(text.len());
    let mut buf = [0; 4];
    for c in text.chars() {
        match raw_byte(c) {
            Some(byte) => out.push(byte),
            None => out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes()),
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

fn set(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<PathBuf> {
    var(name)
        .filter(|dir| !dir.is_empty())
        .map(|dir| from_text(&dir))
}

/// The folder holding `hzksh/` data (history, marks, z): `HZKSH_DATA_HOME`,
/// else `XDG_DATA_HOME`, else `~/.local/share`.
pub fn data_home(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    set(var, "HZKSH_DATA_HOME")
        .or_else(|| set(var, "XDG_DATA_HOME"))
        .or_else(|| set(var, "HOME").map(|home| home.join(".local/share")))
}

/// Creates `dir` readable by you alone, its parents as usual. A folder that
/// is already there keeps its mode.
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    }
}

/// Opens one of hzksh's own files to write, 0600, emptied unless `append`.
pub fn open_private(path: &Path, append: bool) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .mode(0o600)
        .open(path)?;
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(file)
}

/// The folder holding `hzksh/config.toml`: `HZKSH_CONFIG_HOME`, else
/// `XDG_CONFIG_HOME`, else `~/.config`.
pub fn config_home(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    set(var, "HZKSH_CONFIG_HOME")
        .or_else(|| set(var, "XDG_CONFIG_HOME"))
        .or_else(|| set(var, "HOME").map(|home| home.join(".config")))
}

/// The Windows form of the absolute Linux path `path` under WSL:
/// `/mnt/c/Users` is `C:\Users`, anything else is under
/// `\\wsl.localhost\<distro>`. `None` for a relative path.
pub fn to_windows(path: &str, distro: &str) -> Option<String> {
    let rest = path.strip_prefix('/')?;
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let first = parts.clone().next();
    let second = parts.clone().nth(1);
    if first == Some("mnt")
        && let Some(drive) = second
            .filter(|drive| drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic()))
    {
        let tail: Vec<&str> = parts.by_ref().skip(2).collect();
        return Some(format!(
            "{}:\\{}",
            drive.to_ascii_uppercase(),
            tail.join("\\")
        ));
    }
    let all: Vec<&str> = parts.collect();
    Some(
        format!("\\\\wsl.localhost\\{distro}\\{}", all.join("\\"))
            .trim_end_matches('\\')
            .to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hzksh_folders_win_over_the_shared_ones() {
        let vars = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        let only_home = vars(&[("HOME", "/h")]);
        assert_eq!(
            data_home(&only_home),
            Some(PathBuf::from("/h/.local/share"))
        );
        assert_eq!(config_home(&only_home), Some(PathBuf::from("/h/.config")));
        let both = vars(&[
            ("HOME", "/h"),
            ("XDG_DATA_HOME", "/x"),
            ("HZKSH_DATA_HOME", "/r/data"),
            ("XDG_CONFIG_HOME", ""),
        ]);
        assert_eq!(data_home(&both), Some(PathBuf::from("/r/data")));
        assert_eq!(config_home(&both), Some(PathBuf::from("/h/.config")));
    }

    #[test]
    fn linux_paths_in_windows_form() {
        assert_eq!(
            to_windows("/mnt/c/Users/me/a b.txt", "Ubuntu").as_deref(),
            Some(r"C:\Users\me\a b.txt")
        );
        assert_eq!(to_windows("/mnt/d", "Ubuntu").as_deref(), Some(r"D:\"));
        assert_eq!(
            to_windows("/home/me/notes.txt", "Ubuntu").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu\home\me\notes.txt")
        );
        assert_eq!(
            to_windows("/", "Ubuntu").as_deref(),
            Some(r"\\wsl.localhost\Ubuntu")
        );
        assert_eq!(to_windows("notes.txt", "Ubuntu"), None);
    }

    #[test]
    fn raw_bytes_of_the_shell_become_bytes_of_the_path() {
        use std::os::unix::ffi::OsStrExt;
        // `\u{10ffff}` is how the shell carries the byte 0xff.
        let home = |name: &str| (name == "HOME").then(|| "/h\u{10ffff}".to_owned());
        let data = data_home(&home).unwrap();
        assert_eq!(data.as_os_str().as_bytes(), b"/h\xff/.local/share");
        let config = config_home(&home).unwrap();
        assert_eq!(config.as_os_str().as_bytes(), b"/h\xff/.config");
    }
}
