//! `context` prompt segment: `user@host`, only over SSH or as root.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

/// `user@host`, only over SSH or as root.
pub struct Context;

impl Segment for Context {
    fn name(&self) -> &'static str {
        "context"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        let env = ctx.env;
        env("SSH_CONNECTION").is_some() || env("USER").as_deref() == Some("root")
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let env = ctx.env;
        let user = env("USER").unwrap_or_default();
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let color = if user == "root" { 178 } else { 180 };
        Ok(Some(SegmentOut::new(
            format!("{user}@{}", host.trim()),
            color,
        )))
    }
}

hzksh_seg_common::segment_plugin!("context", Context);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn only_over_ssh_or_as_root() {
        assert_eq!(render(&Context, &[("USER", "me")]), None);
        let text = render(&Context, &[("USER", "root")]).unwrap();
        assert!(text.starts_with("root@"), "{text}");
        assert!(render(&Context, &[("USER", "me"), ("SSH_CONNECTION", "1 2 3 4")]).is_some());
    }
}
