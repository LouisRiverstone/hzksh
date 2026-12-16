//! The error type of every plugin call.

use std::fmt;

/// Error returned by any plugin call. `code` is stable and machine-readable;
/// only `message` is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError {
    /// `SCREAMING_SNAKE_CASE` code, e.g. `EXTRACT_UNSUPPORTED`.
    pub code: &'static str,
    /// Human-readable detail, shown to the user.
    pub message: String,
}

impl PluginError {
    /// An error with a stable `code` and a message for the user.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for PluginError {}

/// Any IO failure inside a plugin: `IO_ERROR`.
impl From<std::io::Error> for PluginError {
    fn from(error: std::io::Error) -> Self {
        PluginError::new("IO_ERROR", error.to_string())
    }
}

/// A key name a plugin or its config gave that does not parse:
/// `BIND_INVALID_KEY`.
impl From<crate::KeyParseError> for PluginError {
    fn from(error: crate::KeyParseError) -> Self {
        PluginError::new("BIND_INVALID_KEY", error.to_string())
    }
}
