//! `mc` prompt segment: shows in a shell inside Midnight Commander.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct MidnightCommander;

/// Set by Midnight Commander in the shells it starts.
const VARIABLES: [&str; 1] = ["MC_SID"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for MidnightCommander {
    fn name(&self) -> &'static str {
        "mc"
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
        let text = "mc".to_owned();
        Ok(Some(SegmentOut::new(text, 178).icon("\u{f07b}")))
    }
}

hzksh_seg_common::segment_plugin!("mc", MidnightCommander);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_mc() {
        assert_eq!(render(&MidnightCommander, &[]), None);
        assert_eq!(
            render(&MidnightCommander, &[("MC_SID", "4242")]).as_deref(),
            Some("mc")
        );
    }
}
