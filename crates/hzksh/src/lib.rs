//! hzksh core: parser, executor, line editor and plugin host.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod builtins;
pub mod error;
pub mod exec;
pub mod parse;
pub mod plugin_host;
pub mod shell;

pub use error::ShellError;
