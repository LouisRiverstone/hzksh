//! `svn` prompt segment: the branch of a Subversion working copy (`trunk`,
//! or the name under `branches/` or `tags/`) and its revision.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Svn;

/// What `program args` prints in `dir`, with no terminal and no color.
fn output(program: &str, args: &[&str], dir: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// `^/branches/fix-login/src` → `fix-login`; `^/trunk/docs` → `trunk`.
pub fn branch(relative_url: &str) -> String {
    let parts: Vec<&str> = relative_url.trim_start_matches("^/").split('/').collect();
    match parts
        .iter()
        .position(|part| matches!(*part, "trunk" | "branches" | "tags"))
    {
        Some(at) if parts[at] == "trunk" => "trunk".to_owned(),
        Some(at) => parts.get(at + 1).copied().unwrap_or(parts[at]).to_owned(),
        None => relative_url.trim_start_matches("^/").to_owned(),
    }
}

impl Segment for Svn {
    fn name(&self) -> &'static str {
        "svn"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".svn").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(cwd) = ctx.dir.cwd() else {
            return Ok(None);
        };
        let info = output("svn", &["info", "--show-item", "relative-url"], cwd);
        let revision = output("svn", &["info", "--show-item", "revision"], cwd);
        let text = match (info, revision) {
            (Some(url), Some(rev)) => format!("svn {} r{rev}", branch(&url)),
            (Some(url), None) => format!("svn {}", branch(&url)),
            _ => "svn".to_owned(),
        };
        Ok(Some(SegmentOut::new(text, 76).icon("\u{e0a0}")))
    }
}

hzksh_seg_common::segment_plugin!("svn", Svn);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_from_the_relative_url() {
        assert_eq!(branch("^/trunk"), "trunk");
        assert_eq!(branch("^/trunk/docs"), "trunk");
        assert_eq!(branch("^/branches/fix-login/src"), "fix-login");
        assert_eq!(branch("^/project/tags/v1.2"), "v1.2");
        assert_eq!(branch("^/vendor"), "vendor");
    }
}
