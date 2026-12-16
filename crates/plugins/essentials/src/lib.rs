//! Small interactive plugins, each its own [`Plugin`] so each can be turned
//! off in `config.toml`: `sudo`, `dirhistory`, `history-substring-search`,
//! `history`, `common-aliases`, `colored-man-pages`, `command-not-found`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod aliases;
mod dirhistory;
mod history;
mod not_found;
mod sudo;

use hzksh_api::{Key, Plugin, PluginError};

pub use aliases::{ColoredManPages, CommonAliases};
pub use dirhistory::DirHistory;
pub use history::{History, HistorySubstringSearch};
pub use not_found::CommandNotFound;
pub use sudo::Sudo;

fn key(text: &str) -> Result<Key, PluginError> {
    text.parse()
        .map_err(|_| PluginError::new("BIND_INVALID_KEY", format!("bad key: {text}")))
}

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

pub fn all() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(Sudo),
        Box::new(DirHistory),
        Box::new(History),
        Box::new(HistorySubstringSearch),
        Box::new(CommonAliases),
        Box::new(ColoredManPages),
        Box::new(CommandNotFound),
    ]
}
