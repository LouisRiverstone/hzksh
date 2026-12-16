use std::path::Path;
use std::time::Duration;

use crate::{PluginError, Shell};

/// Lifecycle events a plugin can listen to.
#[derive(Debug, Clone, Copy)]
pub enum HookEvent<'a> {
    /// Working directory changed.
    Chpwd { old: &'a Path, new: &'a Path },
    /// About to draw the prompt.
    Precmd,
    /// A line was accepted and is about to run.
    Preexec { line: &'a str },
    /// A line finished running.
    Postexec {
        line: &'a str,
        status: i32,
        duration: Duration,
    },
}

pub trait Hook: Send + Sync {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError>;
}
