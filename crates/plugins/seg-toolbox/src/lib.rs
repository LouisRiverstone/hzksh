//! `toolbox` prompt segment: the name of the toolbox or distrobox container
//! the shell runs in. Read from `/run/.containerenv` or `CONTAINER_ID`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Toolbox;

const CONTAINER_ENV: &str = "/run/.containerenv";

/// `name="fedora-toolbox-40"` in a `.containerenv` file.
pub fn container_name(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix("name=")?.trim().trim_matches('"');
        (!value.is_empty()).then(|| value.to_owned())
    })
}

fn in_toolbox() -> bool {
    std::path::Path::new("/run/.toolboxenv").exists()
}

impl Segment for Toolbox {
    fn name(&self) -> &'static str {
        "toolbox"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "CONTAINER_ID").is_some() || env(ctx, "TOOLBOX_PATH").is_some() || in_toolbox()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let name = env(ctx, "CONTAINER_ID").or_else(|| {
            let text = std::fs::read_to_string(CONTAINER_ENV).ok()?;
            container_name(&text)
        });
        Ok(name.map(|name| SegmentOut::new(name, 178).icon("\u{f4b7}")))
    }
}

hzksh_seg_common::segment_plugin!("toolbox", Toolbox);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn name_from_env_or_containerenv() {
        assert_eq!(
            render(&Toolbox, &[("CONTAINER_ID", "dev")]).as_deref(),
            Some("dev")
        );
        let text = "engine=\"podman-4.9\"\nname=\"fedora-toolbox-40\"\nid=\"abc\"\n";
        assert_eq!(container_name(text).as_deref(), Some("fedora-toolbox-40"));
        assert_eq!(container_name("engine=\"podman\"\n"), None);
    }
}
