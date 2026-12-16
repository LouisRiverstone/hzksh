use std::path::Path;

use crate::PluginError;

/// What a plugin may read or change in the running shell.
pub trait Shell {
    fn cwd(&self) -> &Path;
    /// Changes directory and fires `chpwd` hooks.
    fn chdir(&mut self, path: &Path) -> Result<(), PluginError>;
    fn var(&self, name: &str) -> Option<String>;
    fn set_var(&mut self, name: &str, value: &str, export: bool);
    fn unset_var(&mut self, name: &str);
    fn last_status(&self) -> i32;
    /// Command history, newest first.
    fn history(&self, limit: usize) -> Vec<String>;
    /// Exported variables: the environment of programs the shell starts.
    fn env(&self) -> Vec<(String, String)>;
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

/// First executable named `program` in a `PATH`-style list.
pub fn find_program(path_var: &str, program: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path_var
        .split(':')
        .filter(|dir| !dir.is_empty())
        .map(|dir| Path::new(dir).join(program))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
}
