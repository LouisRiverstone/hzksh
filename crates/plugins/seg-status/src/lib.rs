//! `status` prompt segment: the exit status of the last command, shown only
//! when it failed; signals by name (`✘INT`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

/// Exit status of the last command, shown only on failure.
pub struct Status;

fn signal_name(status: i32) -> Option<&'static str> {
    let name = match status - 128 {
        1 => "HUP",
        2 => "INT",
        3 => "QUIT",
        6 => "ABRT",
        9 => "KILL",
        11 => "SEGV",
        13 => "PIPE",
        15 => "TERM",
        20 => "TSTP",
        _ => return None,
    };
    Some(name)
}

impl Segment for Status {
    fn name(&self) -> &'static str {
        "status"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.last_status != 0
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text =
            signal_name(ctx.last_status).map_or_else(|| ctx.last_status.to_string(), str::to_owned);
        Ok(Some(SegmentOut::new(
            format!("{}{text}", hzksh_seg_common::hzksh_api::icons::STATUS_ERROR),
            160,
        )))
    }
}

hzksh_seg_common::segment_plugin!("status", Status);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn signals_are_named() {
        assert_eq!(signal_name(130), Some("INT"));
        assert_eq!(signal_name(1), None);
    }

    #[test]
    fn hidden_after_success() {
        assert_eq!(render(&Status, &[]), None);
    }
}
