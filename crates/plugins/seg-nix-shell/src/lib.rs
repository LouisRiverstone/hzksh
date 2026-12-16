//! `nix_shell` prompt segment: inside `nix-shell` or `nix develop`, the
//! shell's name (`name` attribute) or whether it is pure.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct NixShell;

impl Segment for NixShell {
    fn name(&self) -> &'static str {
        "nix_shell"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "IN_NIX_SHELL").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(kind) = env(ctx, "IN_NIX_SHELL") else {
            return Ok(None);
        };
        let text = env(ctx, "name")
            .filter(|n| n != "nix-shell")
            .unwrap_or(kind);
        Ok(Some(SegmentOut::new(text, 74).icon("\u{f313}")))
    }
}

hzksh_seg_common::segment_plugin!("nix_shell", NixShell);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn name_or_purity() {
        assert_eq!(render(&NixShell, &[]), None);
        assert_eq!(
            render(&NixShell, &[("IN_NIX_SHELL", "pure")]).as_deref(),
            Some("pure")
        );
        assert_eq!(
            render(
                &NixShell,
                &[("IN_NIX_SHELL", "impure"), ("name", "devshell")]
            )
            .as_deref(),
            Some("devshell")
        );
    }
}
