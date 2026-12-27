//! Directory marks: `mark NAME` keeps the current directory, `cd @NAME`
//! (or `cd @NAME/sub`) goes back to it from anywhere. Kept in
//! `marks.toml` next to the history.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::shell::Shell;

pub const MARK_IO: &str = "MARK_IO";
pub const MARK_NOT_FOUND: &str = "MARK_NOT_FOUND";

/// Where marks are kept: `hzksh/marks.toml` in the data folder.
pub fn file(shell: &Shell) -> Option<PathBuf> {
    let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
    Some(data.join("hzksh/marks.toml"))
}

/// A mark name: letters, digits, `.`, `-` and `_`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The marks in `path`, by name; none when it does not exist yet.
pub fn load(path: &Path) -> Result<Vec<(String, PathBuf)>, ShellError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ShellError::new(
                MARK_IO,
                format!("{}: {error}", path.display()),
            ));
        }
    };
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        ShellError::new(MARK_IO, format!("{}: {}", path.display(), error.message()))
    })?;
    let mut marks: Vec<(String, PathBuf)> = table
        .into_iter()
        .filter_map(|(name, value)| Some((name, PathBuf::from(value.as_str()?))))
        .collect();
    marks.sort_unstable();
    Ok(marks)
}

/// Writes `marks` to `path`, creating its directory.
pub fn save(path: &Path, marks: &[(String, PathBuf)]) -> Result<(), ShellError> {
    let io =
        |error: std::io::Error| ShellError::new(MARK_IO, format!("{}: {error}", path.display()));
    let table: toml::Table = marks
        .iter()
        .map(|(name, dir)| {
            (
                name.clone(),
                toml::Value::String(dir.to_string_lossy().into_owned()),
            )
        })
        .collect();
    if let Some(dir) = path.parent() {
        hzksh_api::paths::create_private_dir(dir).map_err(io)?;
    }
    let text = toml::to_string(&table).unwrap_or_default();
    crate::fsx::write_atomic(path, text.as_bytes()).map_err(io)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(io)
}

/// Applies `change` to the marks as they are on disk now and saves them,
/// under a lock: two shells never lose each other's marks.
pub fn update(
    path: &Path,
    change: impl FnOnce(&mut Vec<(String, PathBuf)>) -> Result<(), ShellError>,
) -> Result<(), ShellError> {
    let io =
        |error: std::io::Error| ShellError::new(MARK_IO, format!("{}: {error}", path.display()));
    if let Some(dir) = path.parent() {
        hzksh_api::paths::create_private_dir(dir).map_err(io)?;
    }
    let lock = hzksh_api::paths::open_private(&path.with_extension("lock"), true).map_err(io)?;
    lock.lock().map_err(io)?;
    let mut marks = load(path)?;
    change(&mut marks)?;
    marks.sort_unstable();
    save(path, &marks)
}

/// `@NAME` or `@NAME/rest` as a directory: `None` when `word` is not a
/// mark reference, an error when it names no mark.
pub fn resolve(shell: &Shell, word: &str) -> Option<Result<PathBuf, ShellError>> {
    let reference = word.strip_prefix('@')?;
    let (name, rest) = reference.split_once('/').unwrap_or((reference, ""));
    if !valid_name(name) {
        return None;
    }
    let marks = match file(shell).map(|path| load(&path)) {
        Some(Ok(marks)) => marks,
        Some(Err(error)) => return Some(Err(error)),
        None => Vec::new(),
    };
    let found = marks
        .into_iter()
        .find(|(own, _)| own == name)
        .map(|(_, dir)| dir)
        .or_else(|| windows_folder(shell, name));
    let Some(dir) = found else {
        return Some(Err(ShellError::new(
            MARK_NOT_FOUND,
            format!("no such mark `@{name}`; `marks` lists them"),
        )));
    };
    Some(Ok(match rest.is_empty() {
        true => dir,
        false => dir.join(rest),
    }))
}

/// Under WSL, `@downloads`, `@desktop`, `@documents` and `@winhome`: the
/// Windows folders, unless a mark of that name says otherwise.
fn windows_folder(shell: &Shell, name: &str) -> Option<PathBuf> {
    crate::wsl::distro(&|var| shell.var(var))?;
    let data = hzksh_api::paths::data_home(&|var| shell.var(var));
    crate::wsl::known_folder(name, data.as_deref())
}

/// The names of the marks, for Tab after `cd @`; under WSL, the Windows
/// folders too. A mark whose folder is missing here (one that came from
/// another computer through `hzksh sync`) stays saved but is not offered.
pub fn names(shell: &Shell) -> Vec<(String, PathBuf)> {
    let mut marks: Vec<(String, PathBuf)> = file(shell)
        .and_then(|path| load(&path).ok())
        .unwrap_or_default();
    marks.retain(|(_, dir)| dir.is_dir());
    for name in crate::wsl::KNOWN_FOLDERS {
        if marks.iter().any(|(own, _)| own == name) {
            continue;
        }
        if let Some(dir) = windows_folder(shell, name).filter(|dir| dir.is_dir()) {
            marks.push((name.to_owned(), dir));
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_words() {
        assert!(valid_name("api-v2.old_one"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("a/b"));
    }

    #[test]
    fn shells_marking_at_once_lose_nothing() {
        let dir = crate::fsx::private_temp_dir("hzksh-marks-race").unwrap();
        let path = dir.join("marks.toml");
        std::thread::scope(|scope| {
            for n in 0..16 {
                let path = &path;
                scope.spawn(move || {
                    update(path, |marks| {
                        marks.push((format!("m{n}"), PathBuf::from("/srv")));
                        Ok(())
                    })
                    .unwrap();
                });
            }
        });
        assert_eq!(load(&path).unwrap().len(), 16);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn marks_are_saved_and_read_back() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-marks-{}", std::process::id())),
        );
        let path = dir.join("marks.toml");
        assert_eq!(load(&path).unwrap(), []);
        let marks = vec![
            ("api".to_owned(), PathBuf::from("/srv/api")),
            ("notes".to_owned(), PathBuf::from("/home/me/my notes")),
        ];
        save(&path, &marks).unwrap();
        assert_eq!(load(&path).unwrap(), marks);
        let _ = std::fs::remove_dir_all(dir);
    }
}
