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
}
