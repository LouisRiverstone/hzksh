//! `yazi` prompt segment: shows in a shell opened from yazi.
//! Nested more than one level deep, the level shows too (`yazi 2`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Yazi;

/// Set by yazi in the shells it starts.
const VARIABLES: [&str; 1] = ["YAZI_LEVEL"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for Yazi {
    fn name(&self) -> &'static str {
        "yazi"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        active(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(level) = active(ctx) else {
            return Ok(None);
        };
        let text = match level.parse::<u32>() {
            Ok(n) if n > 1 => format!("yazi {n}"),
            _ => "yazi".to_owned(),
        };
        Ok(Some(SegmentOut::new(text, 72).icon("\u{f00b0}")))
    }
}

hzksh_seg_common::segment_plugin!("yazi", Yazi);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_yazi() {
        assert_eq!(render(&Yazi, &[]), None);
        assert_eq!(
            render(&Yazi, &[("YAZI_LEVEL", "1")]).as_deref(),
            Some("yazi")
        );
    }
}
