//! Tool plugins: `z` (frecent directories), `copypath`/`copyfile`
//! (clipboard), `fzf` (Ctrl+R, Ctrl+T, Alt+C) and `nvm`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod clipboard;
mod fzf;
mod nvm;
mod z;

use hzksh_api::{Plugin, PluginError};

pub use clipboard::Clipboard;
pub use fzf::Fzf;
pub use nvm::Nvm;
pub use z::Z;

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

pub fn all() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(Z),
        Box::new(Clipboard),
        Box::new(Fzf),
        Box::new(Nvm),
    ]
}
