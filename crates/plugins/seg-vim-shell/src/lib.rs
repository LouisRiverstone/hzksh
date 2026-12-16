//! `vim_shell` prompt segment: shows in a shell opened from vim or neovim (`:terminal`, `:shell`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct VimShell;

/// Set by vim / neovim in the shells it starts.
const VARIABLES: [&str; 3] = ["NVIM", "VIMRUNTIME", "VIM"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for VimShell {
    fn name(&self) -> &'static str {
        "vim_shell"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        active(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        if active(ctx).is_none() {
            return Ok(None);
        }
        let text = "vim".to_owned();
        Ok(Some(SegmentOut::new(text, 34).icon("\u{e62b}")))
    }
}

hzksh_seg_common::segment_plugin!("vim_shell", VimShell);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_vim_shell() {
        assert_eq!(render(&VimShell, &[]), None);
        assert_eq!(
            render(&VimShell, &[("VIMRUNTIME", "/usr/share/vim/vim91")]).as_deref(),
            Some("vim")
        );
    }
}
