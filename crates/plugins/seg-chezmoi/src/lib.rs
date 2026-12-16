//! `chezmoi` prompt segment: shows in a shell opened by `chezmoi cd` in the source directory.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Chezmoi;

/// Set by chezmoi in the shells it starts.
const VARIABLES: [&str; 1] = ["CHEZMOI"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for Chezmoi {
    fn name(&self) -> &'static str {
        "chezmoi"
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
        let text = "chezmoi".to_owned();
        Ok(Some(SegmentOut::new(text, 33).icon("\u{f015}")))
    }
}

hzksh_seg_common::segment_plugin!("chezmoi", Chezmoi);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_chezmoi() {
        assert_eq!(render(&Chezmoi, &[]), None);
        assert_eq!(
            render(&Chezmoi, &[("CHEZMOI", "1")]).as_deref(),
            Some("chezmoi")
        );
    }
}
