//! `docker_context` prompt segment: the Docker context or host in use when
//! it is not the local default (`DOCKER_CONTEXT`, `DOCKER_HOST`, or
//! `currentContext` in `~/.docker/config.json`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::PathBuf;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home, json_string};

pub struct DockerContext;

fn config_file(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    let dir = env(ctx, "DOCKER_CONFIG")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|home| home.join(".docker")))?;
    Some(dir.join("config.json"))
}

/// The context to show, `None` for the default one.
pub fn context(ctx: &PromptCtx<'_>) -> Option<String> {
    let name = env(ctx, "DOCKER_CONTEXT")
        .or_else(|| env(ctx, "DOCKER_HOST").map(|host| host_name(&host)))
        .or_else(|| {
            let text = std::fs::read_to_string(config_file(ctx)?).ok()?;
            json_string(&text, "currentContext")
        })?;
    (name != "default").then_some(name)
}

/// `tcp://build.example:2376` → `build.example`; a socket path stays whole.
fn host_name(host: &str) -> String {
    let rest = host.split_once("://").map_or(host, |(_, rest)| rest);
    if host.starts_with("unix://") || host.starts_with("npipe://") {
        return rest.to_owned();
    }
    let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
    // `[::1]:2376`: the colons inside the brackets are the address.
    let end = match rest.starts_with('[') {
        true => rest.find(']').map(|at| at + 1),
        false => rest.find(':'),
    };
    rest[..end.unwrap_or(rest.len())].to_owned()
}

impl Segment for DockerContext {
    fn name(&self) -> &'static str {
        "docker_context"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "DOCKER_CONTEXT").is_some()
            || env(ctx, "DOCKER_HOST").is_some()
            || config_file(ctx).is_some_and(|file| file.is_file())
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(context(ctx).map(|name| SegmentOut::new(name, 33).icon("\u{f308}")))
    }
}

hzksh_seg_common::segment_plugin!("docker_context", DockerContext);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn shows_a_context_that_is_not_the_default() {
        assert_eq!(render(&DockerContext, &[("HOME", "/nowhere")]), None);
        let shown = |vars: &[(&str, &str)]| render(&DockerContext, vars);
        assert_eq!(
            shown(&[("DOCKER_CONTEXT", "prod")]).as_deref(),
            Some("prod")
        );
        assert_eq!(shown(&[("DOCKER_CONTEXT", "default")]), None);
        assert_eq!(
            shown(&[("DOCKER_HOST", "ssh://me@build.example:22")]).as_deref(),
            Some("build.example")
        );
        let dir = temp("docker");
        std::fs::write(
            dir.join("config.json"),
            "{\"auths\": {}, \"currentContext\": \"colima\"}",
        )
        .unwrap();
        let dir = dir.to_string_lossy().into_owned();
        assert_eq!(shown(&[("DOCKER_CONFIG", &dir)]).as_deref(), Some("colima"));
    }

    #[test]
    fn ipv6_hosts_are_whole() {
        assert_eq!(host_name("tcp://[::1]:2376"), "[::1]");
        assert_eq!(host_name("ssh://me@[fe80::2]"), "[fe80::2]");
    }
}
