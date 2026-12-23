//! `container` prompt segment: `docker` or `podman` when the shell runs
//! inside a container. A toolbox or distrobox is left to `toolbox`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Container;

/// The engine from what the system shows: the `container` variable that
/// podman and systemd set, `/run/.containerenv` (podman) or `/.dockerenv`.
pub fn engine(variable: Option<&str>, containerenv: bool, dockerenv: bool) -> Option<String> {
    match (variable, containerenv, dockerenv) {
        (Some(name), _, _) if !name.is_empty() => Some(name.to_owned()),
        (_, true, _) => Some("podman".to_owned()),
        (_, _, true) => Some("docker".to_owned()),
        _ => None,
    }
}

impl Segment for Container {
    fn name(&self) -> &'static str {
        "container"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "TOOLBOX_PATH").is_none() && env(ctx, "CONTAINER_ID").is_none()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        if Path::new("/run/.toolboxenv").exists() {
            return Ok(None);
        }
        let found = engine(
            env(ctx, "container").as_deref(),
            Path::new("/run/.containerenv").exists(),
            Path::new("/.dockerenv").exists(),
        );
        Ok(found.map(|name| SegmentOut::new(name, 39).icon("\u{f308}")))
    }
}

hzksh_seg_common::segment_plugin!("container", Container);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_from_the_marks() {
        assert_eq!(
            engine(Some("podman"), true, false).as_deref(),
            Some("podman")
        );
        assert_eq!(engine(None, false, true).as_deref(), Some("docker"));
        assert_eq!(engine(None, false, false), None);
    }
}
