use std::path::Path;

use crate::PluginError;

/// The line being completed, already split into words.
#[derive(Debug, Clone)]
pub struct CompletionCtx<'a> {
    pub words: &'a [String],
    /// Index in `words` of the word under the cursor (may equal `words.len()`
    /// when the cursor sits after a trailing space).
    pub current: usize,
    pub cwd: &'a Path,
}

impl CompletionCtx<'_> {
    pub fn current_word(&self) -> &str {
        self.words.get(self.current).map_or("", String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub value: String,
    pub description: Option<String>,
}

impl Candidate {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            description: None,
        }
    }

    pub fn described(value: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            description: Some(description.into()),
        }
    }
}

/// Completes arguments of one command (registered by command name).
pub trait Completer: Send + Sync {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError>;
}
