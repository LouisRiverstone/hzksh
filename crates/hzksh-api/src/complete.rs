//! Tab completion for the arguments of a command.

use std::path::Path;

use crate::PluginError;

/// The line being completed, already split into words.
#[derive(Debug, Clone)]
pub struct CompletionCtx<'a> {
    /// The command's words up to the cursor, unquoted; `words[0]` is the
    /// command name.
    pub words: &'a [String],
    /// Index in `words` of the word under the cursor (may equal `words.len()`
    /// when the cursor sits after a trailing space).
    pub current: usize,
    /// The shell's working directory.
    pub cwd: &'a Path,
}

impl CompletionCtx<'_> {
    /// The word under the cursor, or `""` after a trailing space.
    pub fn current_word(&self) -> &str {
        self.words.get(self.current).map_or("", String::as_str)
    }
}

/// One completion offered in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Replaces the word under the cursor. Candidates are filtered by what
    /// is typed, so a completer may return them all.
    pub value: String,
    /// Shown dimmed next to the value.
    pub description: Option<String>,
    /// What kind of thing it is, as a named icon from [`crate::icons`]
    /// (`icons::KIND_BRANCH`), drawn before the value.
    pub icon: Option<&'static str>,
}

impl Candidate {
    /// A candidate without description.
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            description: None,
            icon: None,
        }
    }

    /// A candidate with a description: `Candidate::described("push", "Update remote refs")`.
    pub fn described(value: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            description: Some(description.into()),
            icon: None,
        }
    }

    /// Marks the kind of thing it is: `.icon(icons::KIND_BRANCH)`.
    pub fn icon(mut self, icon: &'static str) -> Self {
        self.icon = Some(icon);
        self
    }
}

/// Completes arguments of one command (registered by command name).
pub trait Completer: Send + Sync {
    /// The candidates for `ctx`. An empty list falls back to path
    /// completion.
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError>;
}
