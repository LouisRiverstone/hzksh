//! Where hzksh keeps its files. `HZKSH_CONFIG_HOME` and `HZKSH_DATA_HOME`
//! move only hzksh's own (`hzksh ssh` keeps them in a cache folder on the
//! host), so the XDG folders other programs read stay where they are.

use std::path::PathBuf;

fn set(var: &dyn Fn(&str) -> Option<String>, name: &str) -> Option<PathBuf> {
    var(name).filter(|dir| !dir.is_empty()).map(PathBuf::from)
}

/// The folder holding `hzksh/` data (history, marks, z): `HZKSH_DATA_HOME`,
/// else `XDG_DATA_HOME`, else `~/.local/share`.
pub fn data_home(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    set(var, "HZKSH_DATA_HOME")
        .or_else(|| set(var, "XDG_DATA_HOME"))
        .or_else(|| set(var, "HOME").map(|home| home.join(".local/share")))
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
}
