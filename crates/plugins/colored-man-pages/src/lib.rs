//! `colored-man-pages`: colors for bold, underline and standout in `man`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};

/// Colors for bold, underline and standout in `less`, which is how `man`
/// shows pages.
const MAN_ENV: &str = "LESS_TERMCAP_mb='\x1b[1;31m' LESS_TERMCAP_md='\x1b[1;31m' LESS_TERMCAP_me='\x1b[0m' LESS_TERMCAP_so='\x1b[1;33m\x1b[44m' LESS_TERMCAP_se='\x1b[0m' LESS_TERMCAP_us='\x1b[1;32m' LESS_TERMCAP_ue='\x1b[0m' GROFF_NO_SGR=1 PAGER=less";

pub struct ColoredManPages;

impl Plugin for ColoredManPages {
    fn name(&self) -> &'static str {
        "colored-man-pages"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        for command in ["man", "dman", "debman"] {
            registry.alias(command, &format!("{MAN_ENV} {command}"));
        }
        Ok(())
    }
}
