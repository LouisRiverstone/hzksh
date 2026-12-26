//! Public plugin API for hzksh.
//!
//! Every built-in feature of hzksh (git aliases, prompt segments, completions,
//! key bindings) is a [`Plugin`] written against this crate, the same way a
//! third-party plugin would be. Plugins are compiled into the shell binary.
//!
//! # Stability
//!
//! From 1.0 the crate follows semantic versioning, and [`API_VERSION`] is
//! the major number a plugin is checked against:
//!
//! - A patch or minor version never breaks a plugin that builds today: new
//!   functions, new types, new trait methods with a default body, and new
//!   [`HookEvent`] variants (the enum is `#[non_exhaustive]`, so a `match`
//!   on it keeps a `_ =>` arm).
//! - Only a major version may remove or change what exists. It bumps
//!   [`API_VERSION`], and the shell then skips plugins built for the old one
//!   with a message naming the plugin and both versions.
//! - Before an item goes away it is marked `#[deprecated]`, naming what
//!   replaces it, for at least one whole minor version.
//!
//! `tests/plugin_v1.rs` is a plugin written from outside the crate against
//! version 1; it must keep building until the next major version.

#![warn(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod complete;
mod config;
mod error;
pub mod fuzzy;
mod hook;
pub mod icons;
mod key;
pub mod paths;
mod pick;
mod registry;
mod segment;
mod shell;
pub mod testing;
pub mod ui;

pub use complete::{Candidate, Completer, CompletionCtx};
pub use config::PluginConfig;
pub use error::PluginError;
pub use hook::{Hook, HookEvent};
pub use key::{Key, KeyCode, KeyParseError};
pub use pick::{
    HistoryEntry, Pick, PickAction, PickActionKey, PickFilter, PickItem, PickPreview, Picked,
};
pub use registry::{
    ANY_COMMAND, Command, Conflict, Io, KeyAction, KeyOutcome, LineBuffer, Owned, Registry,
};
pub use segment::{DirCtx, PromptCtx, Segment, SegmentOut, Side, VersionCache};
pub use shell::{
    HISTORY_SCOPE_VAR, Shell, find_program, is_windows_mount, process, scoped_history,
};

/// Bumped on every breaking change of this crate (see the stability rules
/// above). The host skips plugins built against another version.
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
