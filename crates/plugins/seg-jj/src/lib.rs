//! `jj` prompt segment: the bookmarks and short change id of the working
//! copy in a Jujutsu repository. `jj` runs without snapshotting the working
//! copy, so it never writes.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{SEGMENT_LIMIT, output_within};

pub struct Jj;

const TEMPLATE: &str = r#"separate(" ", bookmarks, change_id.shortest(8))"#;
// Releases before bookmarks were named branches.
const OLD_TEMPLATE: &str = r#"separate(" ", branches, change_id.shortest(8))"#;

/// What `program args` prints in `dir`, with no terminal and no color.
fn output(program: &str, args: &[&str], dir: &std::path::Path) -> Option<String> {
    let mut command = std::process::Command::new(program);
    command.args(args).current_dir(dir);
    let out = output_within(&mut command, SEGMENT_LIMIT)?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

impl Segment for Jj {
    fn name(&self) -> &'static str {
        "jj"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".jj").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(root) = ctx.dir.find_up(".jj") else {
            return Ok(None);
        };
        let args = |template| {
            [
                "log",
                "--ignore-working-copy",
                "--no-graph",
                "--color=never",
                "-r",
                "@",
                "-T",
                template,
            ]
        };
        let text = output("jj", &args(TEMPLATE), root)
            .or_else(|| output("jj", &args(OLD_TEMPLATE), root))
            .unwrap_or_default();
        Ok(Some(
            SegmentOut::new(format!("jj {text}").trim_end().to_owned(), 76).icon("\u{e0a0}"),
        ))
    }
}

hzksh_seg_common::segment_plugin!("jj", Jj);
