//! `uptime` prompt segment: how long the machine has been up (`3d 4h`,
//! `5h 12m`, `40m`). Not in the default prompt.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Uptime;

/// Two largest units of `seconds`.
pub fn human(seconds: u64) -> String {
    let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes}m"),
        (0, _) => format!("{hours}h {minutes}m"),
        _ => format!("{days}d {hours}h"),
    }
}

impl Segment for Uptime {
    fn name(&self) -> &'static str {
        "uptime"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let seconds = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|text| {
                let first = text.split_whitespace().next()?;
                first.split('.').next()?.parse::<u64>().ok()
            });
        Ok(seconds.map(|seconds| SegmentOut::new(human(seconds), 66).icon("\u{f017}")))
    }
}

hzksh_seg_common::segment_plugin!("uptime", Uptime);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_units() {
        assert_eq!(human(40 * 60), "40m");
        assert_eq!(human(5 * 3600 + 12 * 60), "5h 12m");
        assert_eq!(human(3 * 86_400 + 4 * 3600 + 59), "3d 4h");
    }
}
