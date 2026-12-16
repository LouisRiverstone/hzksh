//! `ranger` prompt segment: shows in a shell opened from ranger.
//! Nested more than one level deep, the level shows too (`ranger 2`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Ranger;

/// Set by ranger in the shells it starts.
const VARIABLES: [&str; 1] = ["RANGER_LEVEL"];

fn active(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES
        .iter()
        .find_map(|name| env(ctx, name))
        .filter(|value| value != "0")
}

impl Segment for Ranger {
    fn name(&self) -> &'static str {
        "ranger"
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
            Ok(n) if n > 1 => format!("ranger {n}"),
            _ => "ranger".to_owned(),
        };
        Ok(Some(SegmentOut::new(text, 178).icon("\u{f00b0}")))
    }
}

hzksh_seg_common::segment_plugin!("ranger", Ranger);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn shows_only_inside_ranger() {
        assert_eq!(render(&Ranger, &[]), None);
        assert_eq!(
            render(&Ranger, &[("RANGER_LEVEL", "2")]).as_deref(),
            Some("ranger 2")
        );
    }
}
