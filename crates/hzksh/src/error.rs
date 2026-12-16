use std::fmt;

use hzksh_api::PluginError;

/// Error of the shell core. `code` is stable and shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellError {
    pub code: &'static str,
    pub message: String,
}

impl ShellError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ShellError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "hzksh: {} ({})", self.message, self.code)
    }
}

impl std::error::Error for ShellError {}

impl From<PluginError> for ShellError {
    fn from(error: PluginError) -> Self {
        Self::new(error.code, error.message)
    }
}
