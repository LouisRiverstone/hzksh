//! Public plugin API for hzksh.
//!
//! Every built-in feature of hzksh (git aliases, prompt segments, completions,
//! key bindings) is a [`Plugin`] written against this crate, the same way a
//! third-party plugin would be. Plugins are compiled into the shell binary.

#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod complete;
mod config;
mod error;
pub mod fuzzy;
mod hook;
pub mod icons;
mod key;
mod pick;
mod registry;
mod segment;
mod shell;
pub mod ui;

pub use complete::{Candidate, Completer, CompletionCtx};
pub use config::PluginConfig;
pub use error::PluginError;
pub use hook::{Hook, HookEvent};
pub use key::{Key, KeyCode, KeyParseError};
pub use pick::{HistoryEntry, Pick, PickFilter, PickItem};
pub use registry::{ANY_COMMAND, Command, Io, KeyAction, KeyOutcome, LineBuffer, Owned, Registry};
pub use segment::{DirCtx, PromptCtx, Segment, SegmentOut, Side, VersionCache};
pub use shell::{
    HISTORY_SCOPE_VAR, Shell, find_program, is_windows_mount, process, scoped_history,
};

/// Bumped on every breaking change of this crate. The host refuses plugins
/// built against another version.
pub const API_VERSION: u32 = 1;

/// Entry point of a plugin: registers everything it provides.
///
/// ```
/// use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};
///
/// pub struct Hello;
///
/// impl Plugin for Hello {
///     fn name(&self) -> &'static str {
///         "hello"
///     }
///     fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
///         let greeting = config.str("greeting", "hi");
///         registry.alias("hello", &format!("echo {greeting}"));
///         Ok(())
///     }
/// }
/// ```
pub trait Plugin: Send + Sync {
    /// Name used in `config.toml`: `[plugins] <name> = false` turns the
    /// plugin off and `[plugins.<name>]` holds its options.
    fn name(&self) -> &'static str;

    /// The [`API_VERSION`] the plugin was built against. Leave the default.
    fn api_version(&self) -> u32 {
        API_VERSION
    }

    /// Registers what the plugin provides. Runs once at startup; an `Err`
    /// is printed and the plugin is turned off, the shell goes on.
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError>;
}
