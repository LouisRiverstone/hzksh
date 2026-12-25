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

/// Pulumi's name for the settings of the checkout whose `Pulumi.yaml` is
/// `file`: `<project>-<sha1 of that path>-workspace.json`.
fn workspace_name(project: &str, file: &Path) -> Option<String> {
    let mut hasher = sha1dc::Hasher::new();
    hasher.update(file.as_os_str().as_encoded_bytes());
    Some(format!(
        "{project}-{}-workspace.json",
        hasher.finalize().ok()?
    ))
}

/// The stack selected for the checkout with this `Pulumi.yaml`: by its path
/// with links resolved, else as written (what older versions of Pulumi did).
pub fn selected_stack(workspaces: &Path, project: &str, file: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(file).ok();
    let text = resolved
        .iter()
        .map(PathBuf::as_path)
        .chain([file])
        .find_map(|path| {
            std::fs::read_to_string(workspaces.join(workspace_name(project, path)?)).ok()
        })?;
    json_string(&text, "stack")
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
            let file = dir.join("Pulumi.yaml");
            let project = project_name(&std::fs::read_to_string(&file).ok()?)?;
            selected_stack(&pulumi_home(ctx)?.join("workspaces"), &project, &file)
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
        // sha1 of "/w/a/Pulumi.yaml" and of another checkout's.
        let ours = Path::new("/w/a/Pulumi.yaml");
        assert_eq!(
            workspace_name("infra", ours).unwrap(),
            "infra-2241cef55d97fe3f166c49c596f2ed6c42806fa5-workspace.json"
        );
        let write = |name: String, stack: &str| {
            std::fs::write(dir.join(name), format!("{{\"stack\": \"{stack}\"}}")).unwrap();
        };
        write(workspace_name("infra", ours).unwrap(), "dev");
        let other = Path::new("/w/b/Pulumi.yaml");
        write(workspace_name("infra", other).unwrap(), "prod");
        assert_eq!(selected_stack(&dir, "infra", ours).as_deref(), Some("dev"));
        let never = Path::new("/w/c/Pulumi.yaml");
        assert_eq!(selected_stack(&dir, "infra", never), None);
    }
}
