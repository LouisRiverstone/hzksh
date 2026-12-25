//! A shell for plugin tests: a directory and a table of variables, all
//! exported. Not part of the plugin API.
#![doc(hidden)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::{PluginError, Shell};

pub struct FakeShell {
    pub cwd: PathBuf,
    pub vars: HashMap<String, String>,
}

impl FakeShell {
    pub fn new(cwd: &Path, vars: &[(&str, &str)]) -> Self {
        Self {
            cwd: cwd.to_owned(),
            vars: vars
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect(),
        }
    }
}

impl Shell for FakeShell {
    fn cwd(&self) -> &Path {
        &self.cwd
    }
    fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
        self.cwd = path.to_path_buf();
        Ok(())
    }
    fn var(&self, name: &str) -> Option<String> {
        self.vars.get(name).cloned()
    }
    fn set_var(&mut self, name: &str, value: &str, _: bool) {
        self.vars.insert(name.to_owned(), value.to_owned());
    }
    fn unset_var(&mut self, name: &str) {
        self.vars.remove(name);
    }
    fn last_status(&self) -> i32 {
        0
    }
    fn history(&self, _: usize) -> Vec<String> {
        Vec::new()
    }
    fn env(&self) -> Vec<(String, String)> {
        self.vars.clone().into_iter().collect()
    }
}
