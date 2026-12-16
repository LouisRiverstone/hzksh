//! `xplr` prompt segment: shows in a shell opened from xplr.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Xplr;

/// Set by xplr in the shells it starts.
const VARIABLES: [&str; 1] = ["XPLR_PID"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for Xplr {
    fn name(&self) -> &'static str {
        "xplr"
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
        let text = "xplr".to_owned();
        Ok(Some(SegmentOut::new(text, 72).icon("\u{f00b0}")))
    }
}

hzksh_seg_common::segment_plugin!("xplr", Xplr);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_xplr() {
        assert_eq!(render(&Xplr, &[]), None);
        assert_eq!(
            render(&Xplr, &[("XPLR_PID", "999")]).as_deref(),
            Some("xplr")
        );
    }
}
