//! `terraform` prompt segment: the workspace (when not `default`) and the
//! Terraform version, inside a Terraform project or while `terraform` / `tofu`
//! is typed. The workspace comes from `TF_WORKSPACE` or
//! `.terraform/environment`; the version from `.terraform-version` or
//! `terraform version` (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_lang_common::{binary, first_version, run_version};
use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Terraform;

fn workspace(ctx: &PromptCtx<'_>) -> Option<String> {
    env(ctx, "TF_WORKSPACE").or_else(|| {
        let cwd = ctx.dir.cwd()?;
        let text = std::fs::read_to_string(cwd.join(".terraform/environment")).ok()?;
        Some(text.trim().to_owned()).filter(|name| !name.is_empty())
    })
}

fn version(ctx: &PromptCtx<'_>) -> Option<String> {
    if let Some(dir) = ctx.dir.find_up(".terraform-version") {
        let text = std::fs::read_to_string(dir.join(".terraform-version")).ok()?;
        return text.lines().next().map(|line| line.trim().to_owned());
    }
    let terraform = binary(ctx, "terraform").or_else(|| binary(ctx, "tofu"))?;
    ctx.versions.get_or_compute("terraform", &terraform, &|| {
        first_version(&run_version(&terraform, &["version"])?)
    })
}

/// Whether a workspace name looks like production (`prod`, `production`).
pub fn is_production(name: &str) -> bool {
    name.to_lowercase().contains("prod")
}

/// `workspace version`, either part left out when unknown.
pub fn text(workspace: Option<String>, version: Option<String>) -> Option<String> {
    let workspace = workspace.filter(|name| name != "default");
    match (workspace, version) {
        (Some(w), Some(v)) => Some(format!("{w} {v}")),
        (w, v) => w.or(v),
    }
}

impl Segment for Terraform {
    fn name(&self) -> &'static str {
        "terraform"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.has_ext_in_cwd("tf") || ctx.dir.has_in_cwd(".terraform")
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let workspace = workspace(ctx);
        // A production workspace stands out, as a production cluster does.
        let color = match workspace.as_deref().is_some_and(is_production) {
            true => 160,
            false => 38,
        };
        let text = text(workspace, version(ctx));
        Ok(text.map(|text| SegmentOut::new(text, color).icon("\u{f1062}")))
    }
}

hzksh_seg_common::segment_plugin!("terraform", Terraform);

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::ffi::OsString;

    use hzksh_seg_common::hzksh_api::DirCtx;
    use hzksh_seg_common::testing::{render_in, temp};

    use super::*;

    #[test]
    fn production_workspaces() {
        assert!(is_production("prod-eu"));
        assert!(is_production("Production"));
        assert!(!is_production("staging"));
    }

    #[test]
    fn workspace_and_version() {
        assert_eq!(
            text(Some("prod".into()), Some("1.9.5".into())).as_deref(),
            Some("prod 1.9.5")
        );
        assert_eq!(
            text(Some("default".into()), Some("1.9.5".into())).as_deref(),
            Some("1.9.5")
        );
        assert_eq!(text(Some("prod".into()), None).as_deref(), Some("prod"));
        assert_eq!(text(None, None), None);
    }

    #[test]
    fn reads_the_project_files() {
        let dir = temp("terraform");
        std::fs::create_dir_all(dir.join(".terraform")).unwrap();
        std::fs::write(dir.join(".terraform/environment"), "staging\n").unwrap();
        std::fs::write(dir.join(".terraform-version"), "1.8.0\n").unwrap();
        let names: HashSet<OsString> = ["main.tf", ".terraform", ".terraform-version"]
            .iter()
            .map(OsString::from)
            .collect();
        let ctx = DirCtx {
            levels: vec![(dir.to_path_buf(), names)],
        };
        assert_eq!(
            render_in(&Terraform, &ctx, &[]).as_deref(),
            Some("staging 1.8.0")
        );
        assert_eq!(render_in(&Terraform, &DirCtx::default(), &[]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
