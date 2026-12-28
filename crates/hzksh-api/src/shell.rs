//! The running shell, as plugins see it.

use std::path::Path;

use crate::PluginError;

/// What a plugin may read or change in the running shell.
pub trait Shell {
    /// The working directory.
    fn cwd(&self) -> &Path;
    /// Changes directory and fires `chpwd` hooks.
    fn chdir(&mut self, path: &Path) -> Result<(), PluginError>;
    /// A shell variable, exported or not.
    fn var(&self, name: &str) -> Option<String>;
    /// Sets a variable; `export` also puts it in the environment of the
    /// programs the shell starts.
    fn set_var(&mut self, name: &str, value: &str, export: bool);
    /// Removes a variable.
    fn unset_var(&mut self, name: &str);
    /// Exit status of the last command (`$?`).
    fn last_status(&self) -> i32;
    /// Command history, newest first.
    fn history(&self, limit: usize) -> Vec<String>;
    /// Commands that were run in `dir`, newest first. A shell that does not
    /// record directories gives the whole history.
    fn history_in(&self, dir: &Path, limit: usize) -> Vec<String> {
        let _ = dir;
        self.history(limit)
    }
    /// `(number, command)` of the last `limit` entries, newest first. A
    /// number stays with its entry while the history keeps it, so it can be
    /// given to [`Shell::delete_history`].
    fn history_numbered(&self, limit: usize) -> Vec<(i64, String)> {
        let entries = self.history(limit);
        let count = i64::try_from(entries.len()).unwrap_or(i64::MAX);
        entries
            .into_iter()
            .zip((1..=count).rev())
            .map(|(entry, number)| (number, entry))
            .collect()
    }
    /// The last `limit` commands with their directory, time, duration,
    /// status and session, newest first. A shell that keeps only the text
    /// gives that alone.
    fn history_entries(&self, limit: usize) -> Vec<crate::HistoryEntry> {
        self.history(limit)
            .into_iter()
            .map(|command| crate::HistoryEntry {
                command,
                ..crate::HistoryEntry::default()
            })
            .collect()
    }
    /// The session [`crate::HistoryEntry::session`] gives for commands of
    /// this shell.
    fn session(&self) -> Option<i64> {
        None
    }
    /// Lets the user choose from `pick` in the terminal; `None` when they
    /// close it, or when this shell cannot draw it.
    fn pick(&mut self, pick: crate::Pick) -> Option<Vec<String>> {
        let _ = pick;
        None
    }
    /// Whether `text` looks like a secret (a token, a password, a key) by the
    /// patterns the shell keeps out of the history; such text should not be
    /// stored. A shell without those patterns says no.
    fn looks_secret(&self, text: &str) -> bool {
        let _ = text;
        false
    }
    /// What the last typed line wrote, as plain text; `None` when the shell
    /// does not keep it (`[terminal] keep_output` off) or it wrote nothing.
    fn last_output(&self) -> Option<String> {
        None
    }
    /// Puts `line` in the next prompt, to be edited or run with Enter;
    /// `false` when there is no prompt (a script).
    fn set_next_line(&mut self, line: &str) -> bool {
        let _ = line;
        false
    }
    /// Runs `body` with Ctrl+C only noted, for a command that waits in a
    /// loop: what `body` is given says whether it was pressed.
    fn interruptible(&mut self, body: &mut dyn FnMut(&dyn Fn() -> bool)) {
        body(&|| false);
    }
    /// Like [`Shell::pick`], with `preview` giving the lines shown beside
    /// the list for the selected value (a diff, a log), asked once per value.
    /// Lines starting with `+`, `-` or `@@` are colored as in a diff. A shell
    /// that cannot show a preview shows the list alone.
    fn pick_with_preview(
        &mut self,
        pick: crate::Pick,
        preview: &dyn Fn(&str) -> Vec<String>,
    ) -> Option<Vec<String>> {
        let _ = preview;
        self.pick(pick)
    }
    /// Like [`Shell::pick`], with `actions` as more keys that close the
    /// list (Alt+O, Del), and an optional preview as in
    /// [`Shell::pick_with_preview`]: which one closed it (`None` for Enter)
    /// and the values. A shell without such keys only closes on Enter.
    fn pick_with_actions(
        &mut self,
        pick: crate::Pick,
        preview: Option<crate::PickPreview<'_>>,
        actions: &[crate::PickAction],
    ) -> Option<crate::Picked> {
        let _ = actions;
        let values = match preview {
            Some(preview) => self.pick_with_preview(pick, preview),
            None => self.pick(pick),
        }?;
        Some(crate::Picked {
            action: None,
            values,
        })
    }
    /// Like [`Shell::pick`], also giving the items taken out with Shift+Del
    /// (when [`crate::Pick::removable`]).
    fn pick_removing(&mut self, pick: crate::Pick) -> (Option<Vec<String>>, Vec<String>) {
        (self.pick(pick), Vec::new())
    }
    /// Removes every entry of the history.
    fn clear_history(&mut self) -> Result<(), PluginError> {
        Err(PluginError::new(
            "HISTORY_NOT_KEPT",
            "no history is kept here",
        ))
    }
    /// Removes the entry `number` (from [`Shell::history_numbered`]);
    /// `false` when there is none.
    fn delete_history(&mut self, number: i64) -> Result<bool, PluginError> {
        let _ = number;
        Err(PluginError::new(
            "HISTORY_NOT_KEPT",
            "no history is kept here",
        ))
    }
    /// Exported variables: the environment of programs the shell starts.
    fn env(&self) -> Vec<(String, String)>;
    /// Every command name the shell knows: builtins, aliases, functions,
    /// plugin commands and, once scanned, the programs in `$PATH`.
    fn command_names(&self) -> Vec<String> {
        Vec::new()
    }
    /// `(name, value)` of every alias, the user's and the plugins'.
    fn aliases(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// `(name, expansion)` of every abbreviation.
    fn abbreviations(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    /// A named icon from [`crate::icons`] as the user's icon mode draws it
    /// (or their override); empty when the mode has nothing for it.
    fn icon(&self, glyph: &str) -> String {
        glyph.to_owned()
    }
    /// The plugin that defined alias `name`; `None` for the user's own.
    fn alias_owner(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }
    /// Runs `line` as if typed, aliases and functions included, and returns
    /// its status. Output goes to the terminal.
    fn run(&mut self, line: &str) -> i32 {
        let _ = line;
        127
    }
}

/// Shell variable that picks the history that history-based keys use:
/// `directory` for the commands run in the current directory, anything
/// else for all of them.
pub const HISTORY_SCOPE_VAR: &str = "HZKSH_HISTORY_SCOPE";

/// The history in the scope [`HISTORY_SCOPE_VAR`] selects, newest first.
pub fn scoped_history(shell: &dyn Shell, limit: usize) -> Vec<String> {
    match shell.var(HISTORY_SCOPE_VAR).as_deref() {
        Some("directory") => shell.history_in(shell.cwd(), limit),
        _ => shell.history(limit),
    }
}

/// A [`std::process::Command`] for `program` as the shell would run it: found
/// through the shell's `PATH`, with its exported variables and cwd. `None`
/// when `program` is not installed.
pub fn process(shell: &dyn Shell, program: &str) -> Option<std::process::Command> {
    let path = match program.contains('/') {
        true => Some(std::path::PathBuf::from(program)),
        false => find_program(&shell.var("PATH")?, program),
    }?;
    let mut command = std::process::Command::new(path);
    command
        .env_clear()
        .envs(shell.env())
        .current_dir(shell.cwd());
    Some(command)
}

/// Windows drives mounted by WSL (`/mnt/c/...`): every lookup there is a
/// slow 9P round trip.
pub fn is_windows_mount(dir: &Path) -> bool {
    let mut parts = dir.components().skip(1);
    let mnt = parts.next().is_some_and(|c| c.as_os_str() == "mnt");
    let drive = parts.next().is_some_and(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.len() == 1 && name.chars().all(|ch| ch.is_ascii_alphabetic())
    });
    mnt && drive
}

/// First executable named `program` in a `PATH`-style list. Windows
/// programs only run under WSL by their full name (`clip.exe`), so a name
/// without an extension skips the Windows drives.
pub fn find_program(path_var: &str, program: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let windows_name = program.contains('.');
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty())
        .filter(|dir| windows_name || !is_windows_mount(Path::new(dir)))
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_drives_are_recognized() {
        assert!(is_windows_mount(Path::new("/mnt/c/Windows/System32")));
        assert!(is_windows_mount(Path::new("/mnt/d")));
        assert!(!is_windows_mount(Path::new("/mnt/data/bin")));
        assert!(!is_windows_mount(Path::new("/mnt/wsl/docker-desktop/bin")));
        assert!(!is_windows_mount(Path::new("/usr/bin")));
    }
}
