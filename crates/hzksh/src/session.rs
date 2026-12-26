//! `[session] restore = true`: a new terminal opens in the directory the
//! last one was in, with its `pushd` stack. When the terminal names its tab
//! or pane (`TMUX_PANE`, `KITTY_WINDOW_ID`, `WT_SESSION`), each one keeps
//! its own place; the last place of any terminal is the fallback.
//!
//! The places are files under `$XDG_STATE_HOME/hzksh/session`, written
//! whole (a new file renamed over the old one) and readable by you alone.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::shell::Shell;

/// The file every terminal writes: where the last one was.
const LAST: &str = "last";
/// A tab's own file left this long is removed.
const KEEP: Duration = Duration::from_secs(30 * 86_400);

/// Whether `[session] restore` is on.
pub fn enabled(shell: &Shell) -> bool {
    shell
        .config
        .section("session")
        .and_then(|table| table.get("restore"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

/// Where the places are kept.
pub fn dir(var: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = var("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("hzksh/session"))
}

/// The name of this tab's file: the most specific id the terminal gives
/// (a tmux pane inside a Windows Terminal tab is the pane), made safe for
/// a file name.
pub fn terminal_id(var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let (kind, id) = [
        ("tmux", "TMUX_PANE"),
        ("kitty", "KITTY_WINDOW_ID"),
        ("wt", "WT_SESSION"),
    ]
    .into_iter()
    .find_map(|(kind, name)| Some((kind, var(name).filter(|id| !id.trim().is_empty())?)))?;
    let safe: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    (!safe.is_empty()).then(|| format!("{kind}-{safe}"))
}

/// The directory and the stack, one path after another with a NUL between
/// them: a path may hold a newline, never a NUL.
pub fn encode(cwd: &Path, stack: &[PathBuf]) -> Vec<u8> {
    let mut out = cwd.as_os_str().as_bytes().to_vec();
    for dir in stack {
        out.push(0);
        out.extend_from_slice(dir.as_os_str().as_bytes());
    }
    out
}

/// The directory and the stack in `bytes`, those that are still
/// directories; `None` when the directory itself is gone.
pub fn decode(bytes: &[u8], is_dir: &dyn Fn(&Path) -> bool) -> Option<(PathBuf, Vec<PathBuf>)> {
    let mut paths = bytes
        .split(|byte| *byte == 0)
        .map(|raw| PathBuf::from(OsStr::from_bytes(raw)))
        .filter(|path| path.is_absolute());
    let cwd = paths.next().filter(|dir| is_dir(dir))?;
    let stack = paths.filter(|dir| is_dir(dir)).collect();
    Some((cwd, stack))
}

/// Keeps where this shell is, for the next terminal.
pub fn save(shell: &Shell) {
    if !enabled(shell) {
        return;
    }
    let var = |name: &str| shell.var(name);
    let Some(dir) = dir(&var) else {
        return;
    };
    if hzksh_api::paths::create_private_dir(&dir).is_err() {
        return;
    }
    let bytes = encode(&shell.cwd, &shell.dir_stack);
    if let Some(id) = terminal_id(&var) {
        let _ = crate::fsx::write_atomic(&dir.join(id), &bytes);
    }
    let _ = crate::fsx::write_atomic(&dir.join(LAST), &bytes);
}

/// A shell that starts in the home directory goes where this tab was, or
/// else where the last terminal was, and gets its stack back.
pub fn restore(shell: &mut Shell, home: Option<&Path>) {
    if !enabled(shell) || !home.is_some_and(|home| shell.cwd == home) {
        return;
    }
    let var = |name: &str| shell.var(name);
    let Some(dir) = dir(&var) else {
        return;
    };
    let own = terminal_id(&var).map(|id| dir.join(id));
    forget_old(&dir, own.as_deref());
    let saved = own
        .into_iter()
        .chain([dir.join(LAST)])
        .find_map(|file| decode(&std::fs::read(file).ok()?, &|path| path.is_dir()));
    let Some((cwd, stack)) = saved else {
        return;
    };
    if shell.change_dir(&cwd, true).is_ok() {
        shell.dir_stack = stack;
    }
}

/// Removes the files of tabs not seen for [`KEEP`].
fn forget_old(dir: &Path, own: Option<&Path>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name() == Some(OsStr::new(LAST)) || Some(path.as_path()) == own {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > KEEP);
        if old && entry.file_type().is_ok_and(|kind| kind.is_file()) {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn the_most_specific_tab_id_names_the_file() {
        assert_eq!(
            terminal_id(&vars(&[("WT_SESSION", "1a2b-3c"), ("TMUX_PANE", "%3")])),
            Some("tmux-3".to_owned())
        );
        assert_eq!(
            terminal_id(&vars(&[("WT_SESSION", "../../etc/x")])),
            Some("wt-etcx".to_owned())
        );
        assert_eq!(
            terminal_id(&vars(&[("KITTY_WINDOW_ID", "2")])),
            Some("kitty-2".to_owned())
        );
        assert_eq!(terminal_id(&vars(&[("WT_SESSION", " ")])), None);
        assert_eq!(terminal_id(&vars(&[])), None);
        assert_eq!(
            dir(&vars(&[("HOME", "/h")])),
            Some(PathBuf::from("/h/.local/state/hzksh/session"))
        );
    }

    #[test]
    fn each_tab_comes_back_to_its_place_and_a_new_one_to_the_last() {
        use std::os::unix::fs::PermissionsExt;
        let home = crate::fsx::private_temp_dir("hzksh-session").unwrap();
        let (a, b) = (home.join("a"), home.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let shell_in = |tab: &str, on: bool| {
            let mut shell = Shell::new(crate::shell::Vars::default(), home.clone());
            shell.vars.set("HOME", &home.display().to_string());
            shell.vars.set("XDG_STATE_HOME", "");
            shell.vars.set("TMUX_PANE", tab);
            shell.config =
                crate::config::Config::parse(&format!("[session]\nrestore = {on}\n")).unwrap();
            shell
        };
        let mut first = shell_in("%1", true);
        first.change_dir(&a, true).unwrap();
        first.dir_stack = vec![b.clone(), home.join("gone")];
        save(&first);
        let mut second = shell_in("%2", true);
        second.change_dir(&b, true).unwrap();
        save(&second);
        let file = home.join(".local/state/hzksh/session/tmux-1");
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let mut again = shell_in("%1", true);
        restore(&mut again, Some(&home));
        assert_eq!(
            (again.cwd.as_path(), again.dir_stack.as_slice()),
            (a.as_path(), &[b.clone()][..])
        );
        let mut new_tab = shell_in("%7", true);
        restore(&mut new_tab, Some(&home));
        assert_eq!(new_tab.cwd, b);
        // Off, or opened somewhere else: it stays.
        let mut off = shell_in("%1", false);
        restore(&mut off, Some(&home));
        assert_eq!(off.cwd, home);
        let mut split = shell_in("%1", true);
        split.change_dir(&b, true).unwrap();
        restore(&mut split, Some(&home));
        assert_eq!(split.cwd, b);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn places_come_back_without_the_folders_that_are_gone() {
        let stack = [PathBuf::from("/a\nb"), PathBuf::from("/gone"), "/c".into()];
        let bytes = encode(Path::new("/w"), &stack);
        let exists = |path: &Path| path != Path::new("/gone");
        assert_eq!(
            decode(&bytes, &exists),
            Some((PathBuf::from("/w"), vec!["/a\nb".into(), "/c".into()]))
        );
        assert_eq!(decode(b"/gone\0/c", &exists), None);
        assert_eq!(decode(b"relative", &|_| true), None);
        assert_eq!(decode(b"", &|_| true), None);
    }
}
