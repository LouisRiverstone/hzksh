//! Public plugin API for hzksh.
//!
//! Every built-in feature of hzksh (git aliases, prompt segments, completions,
//! key bindings) is a [`Plugin`] written against this crate, the same way a
//! third-party plugin would be. Plugins are compiled into the shell binary.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod complete;
mod config;
mod error;
mod hook;
mod key;
mod registry;
mod segment;
mod shell;

pub use complete::{Candidate, Completer, CompletionCtx};
pub use config::PluginConfig;
pub use error::PluginError;
pub use hook::{Hook, HookEvent};
pub use key::{Key, KeyCode, KeyParseError};
pub use registry::{Command, Io, KeyAction, KeyOutcome, LineBuffer, Owned, Registry};
pub use segment::{DirCtx, PromptCtx, Segment, SegmentOut, Side, VersionCache};
pub use shell::{
    HISTORY_SCOPE_VAR, Shell, find_program, is_windows_mount, process, scoped_history,
};

/// Bumped on every breaking change of this crate. The host refuses plugins
/// built against another version.
pub const API_VERSION: u32 = 1;

/// Entry point of a plugin: registers everything it provides.
pub trait Plugin: Send + Sync {
    fn name(&self) -> &'static str;

    fn api_version(&self) -> u32 {
        API_VERSION
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError>;
}
