//! `direnv` prompt segment: shows when direnv has loaded an `.envrc` for the
//! current directory (`DIRENV_DIR` is set).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Direnv;

impl Segment for Direnv {
    fn name(&self) -> &'static str {
        "direnv"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "DIRENV_DIR").is_some()
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(Some(SegmentOut::new("direnv", 178).icon("\u{25bc}")))
    }
}

hzksh_seg_common::segment_plugin!("direnv", Direnv);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn only_when_loaded() {
        assert_eq!(render(&Direnv, &[]), None);
        assert_eq!(
            render(&Direnv, &[("DIRENV_DIR", "-/home/u/p")]).as_deref(),
            Some("direnv")
        );
    }
}
