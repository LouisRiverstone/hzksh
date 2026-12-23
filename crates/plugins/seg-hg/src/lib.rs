//! `hg` prompt segment: the Mercurial branch, and the active bookmark, read
//! from `.hg` (no program is run).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Hg;

/// `branch` or `branch bookmark`; the branch file is missing on `default`.
pub fn label(branch: Option<&str>, bookmark: Option<&str>) -> String {
    let branch = branch
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("default");
    match bookmark.map(str::trim).filter(|b| !b.is_empty()) {
        Some(bookmark) => format!("{branch} {bookmark}"),
        None => branch.to_owned(),
    }
}

fn read(root: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(root.join(".hg").join(file)).ok()
}

impl Segment for Hg {
    fn name(&self) -> &'static str {
        "hg"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".hg").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(root) = ctx.dir.find_up(".hg") else {
            return Ok(None);
        };
        let text = label(
            read(root, "branch").as_deref(),
            read(root, "bookmarks.current").as_deref(),
        );
        Ok(Some(
            SegmentOut::new(format!("hg {text}"), 76).icon("\u{e0a0}"),
        ))
    }
}

hzksh_seg_common::segment_plugin!("hg", Hg);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_and_bookmark() {
        assert_eq!(label(None, None), "default");
        assert_eq!(label(Some("stable\n"), Some("fix")), "stable fix");
    }
}
