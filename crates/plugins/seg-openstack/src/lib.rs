//! `openstack` prompt segment: the cloud (`OS_CLOUD`) and project
//! (`OS_PROJECT_NAME`) the OpenStack tools will use.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct OpenStack;

impl Segment for OpenStack {
    fn name(&self) -> &'static str {
        "openstack"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "OS_CLOUD").is_some() || env(ctx, "OS_PROJECT_NAME").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let parts: Vec<String> = [env(ctx, "OS_CLOUD"), env(ctx, "OS_PROJECT_NAME")]
            .into_iter()
            .flatten()
            .collect();
        Ok(Some(SegmentOut::new(parts.join("/"), 160).icon("\u{f0c2}")))
    }
}

hzksh_seg_common::segment_plugin!("openstack", OpenStack);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn cloud_and_project() {
        assert_eq!(render(&OpenStack, &[]), None);
        assert_eq!(
            render(&OpenStack, &[("OS_CLOUD", "lab")]).as_deref(),
            Some("lab")
        );
        assert_eq!(
            render(
                &OpenStack,
                &[("OS_CLOUD", "lab"), ("OS_PROJECT_NAME", "web")]
            )
            .as_deref(),
            Some("lab/web")
        );
    }
}
