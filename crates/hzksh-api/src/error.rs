use std::fmt;

/// Error returned by any plugin call. `code` is stable and machine-readable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginError {
    pub code: &'static str,
    pub message: String,
}

impl PluginError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for PluginError {}
