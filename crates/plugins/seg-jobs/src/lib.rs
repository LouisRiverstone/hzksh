//! `jobs` prompt segment: how many background jobs this shell has.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

/// Background jobs of this shell.
pub struct Jobs;

impl Segment for Jobs {
    fn name(&self) -> &'static str {
        "jobs"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.jobs > 0
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = match ctx.jobs {
            1 => String::new(),
            n => n.to_string(),
        };
        Ok(Some(
            SegmentOut::new(text, 70).icon(hzksh_seg_common::hzksh_api::icons::JOBS),
        ))
    }
}

hzksh_seg_common::segment_plugin!("jobs", Jobs);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn hidden_without_jobs() {
        assert_eq!(render(&Jobs, &[]), None);
    }
}
