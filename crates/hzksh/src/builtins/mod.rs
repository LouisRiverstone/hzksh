//! Commands implemented inside the shell.

mod job;

use std::io;

use crate::ShellError;
use crate::shell::Shell;

pub const BUILTIN_IO: &str = "BUILTIN_IO";

pub fn io_error(error: io::Error) -> ShellError {
    ShellError::new(BUILTIN_IO, error.to_string())
}

/// Registers every core builtin.
pub fn install(shell: &mut Shell) {
    shell.builtins.insert("jobs", job::jobs);
    shell.builtins.insert("fg", job::fg);
    shell.builtins.insert("bg", job::bg);
}
