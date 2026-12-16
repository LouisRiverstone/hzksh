//! hzksh core: parser, executor, line editor and plugin host.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod error;
pub mod parse;
pub mod plugin_host;

pub use error::ShellError;
