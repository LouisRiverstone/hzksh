//! Shell lifecycle hooks.

use std::path::Path;
use std::time::Duration;

use crate::{PluginError, Shell};

/// Lifecycle events a plugin can listen to.
#[derive(Debug, Clone, Copy)]
pub enum HookEvent<'a> {
    /// Working directory changed.
    Chpwd {
        /// The directory left.
        old: &'a Path,
        /// The new working directory.
        new: &'a Path,
    },
    /// The rc files were read; nothing has run yet. Fires once, also for
    /// `-i -c` and `-i script`, where no prompt is drawn.
    Ready,
    /// About to draw the prompt.
    Precmd,
    /// Enter was pressed on an empty line.
    EmptyLine,
    /// A line was accepted and is about to run.
    Preexec {
        /// The line as typed.
        line: &'a str,
    },
    /// A line finished running.
    Postexec {
        /// The line as typed.
        line: &'a str,
        /// Its exit status.
        status: i32,
        /// How long it ran.
        duration: Duration,
    },
}

/// Runs on [`HookEvent`]s. A failure is printed and the shell goes on.
pub trait Hook: Send + Sync {
    /// Called for every event; ignore the ones you do not need.
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError>;
}
