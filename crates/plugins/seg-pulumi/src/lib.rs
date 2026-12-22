//! `pulumi` prompt segment: the selected stack inside a Pulumi project, read
//! from Pulumi's workspace file without running `pulumi`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home, json_string};

pub struct Pulumi;

/// The `name:` of a `Pulumi.yaml`.
pub fn project_name(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix("name:")?.trim().trim_matches(['"', '\'']);
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// The stack in the newest `<project>-<hash>-workspace.json` under
/// `workspaces`: Pulumi keeps one per checkout of the project.
pub fn selected_stack(workspaces: &Path, project: &str) -> Option<String> {
    let prefix = format!("{project}-");
    let newest = std::fs::read_dir(workspaces)
        .ok()?
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with(&prefix) && name.ends_with("-workspace.json")
        })
        .max_by_key(|entry| entry.metadata().and_then(|meta| meta.modified()).ok())?;
    json_string(&std::fs::read_to_string(newest.path()).ok()?, "stack")
}

fn pulumi_home(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "PULUMI_HOME")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|home| home.join(".pulumi")))
}

impl Segment for Pulumi {
    fn name(&self) -> &'static str {
        "pulumi"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up("Pulumi.yaml").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let stack = (|| {
            let dir = ctx.dir.find_up("Pulumi.yaml")?;
            let project = project_name(&std::fs::read_to_string(dir.join("Pulumi.yaml")).ok()?)?;
            selected_stack(&pulumi_home(ctx)?.join("workspaces"), &project)
        })();
        Ok(stack.map(|stack| SegmentOut::new(stack, 135).icon("\u{f0c2}")))
    }
}

hzksh_seg_common::segment_plugin!("pulumi", Pulumi);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::temp;

    use super::*;

    #[test]
    fn stack_comes_from_the_project_workspace() {
        assert_eq!(
            project_name("name: infra\nruntime: go\n").as_deref(),
            Some("infra")
        );
        let dir = temp("pulumi");
        std::fs::write(
            dir.join("infra-ab12-workspace.json"),
            "{\n  \"stack\": \"dev\"\n}",
        )
        .unwrap();
        std::fs::write(
            dir.join("other-cd34-workspace.json"),
            "{\"stack\": \"prod\"}",
        )
        .unwrap();
        assert_eq!(selected_stack(&dir, "infra").as_deref(), Some("dev"));
        assert_eq!(selected_stack(&dir, "missing"), None);
    }
}
