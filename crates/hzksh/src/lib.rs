//! hzksh core: parser, executor, line editor and plugin host.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod ai_sessions;
pub mod autoload;
pub mod builtins;
mod bundle;
pub mod bytes;
pub mod calc;
pub mod capture;
pub mod clean;
mod cli;
pub mod config;
pub mod config_check;
pub mod crash;
pub mod digest;
pub mod editor;
pub mod error;
pub mod estimate;
pub mod exec;
pub mod fmt;
mod fsx;
pub mod guard;
pub mod hints;
pub mod history_prune;
pub mod i18n;
pub mod images;
pub mod marks;
pub mod palette;
pub mod parse;
pub mod picker;
pub mod plugin_host;
pub mod posix_check;
pub mod present;
pub mod procs;
pub mod profiles;
pub mod project;
pub mod prompt;
pub mod quantity;
pub mod rc;
pub mod repl;
pub mod safety;
pub mod secrets;
pub mod session;
pub mod shell;
pub mod snippets;
mod startup;
pub mod sysread;
pub mod tasks;
pub mod terminal;
pub mod theme;
pub mod tips;
pub mod ui;
pub mod vault;
pub mod wsl_path;
pub mod yaml;

/// Source of the `src/lib.rs` that `hzksh plugin new` writes (`{name}` and
/// `{command}` are filled in).
pub use cli::PLUGIN_TEMPLATE;
pub use cli::USAGES as SUBCOMMANDS;
pub mod update;
pub mod wsl;

pub use bundle::bundled_plugins;
pub use error::ShellError;
pub use startup::run;

/// The text of `hzksh --help`: options and commands.
pub const USAGE: &str = startup::HELP;
