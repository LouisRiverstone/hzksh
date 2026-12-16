//! `load` prompt segment: the 1-minute load average from `/proc/loadavg`,
//! colored by how busy the CPUs are.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Load;

/// First field of `/proc/loadavg`.
pub fn one_minute(loadavg: &str) -> Option<f64> {
    loadavg.split_whitespace().next()?.parse().ok()
}

/// Green below half the CPUs busy, yellow below 70%, red above.
pub fn color(load: f64, cpus: usize) -> u8 {
    let ratio = load / cpus.max(1) as f64;
    match ratio {
        r if r < 0.5 => 70,
        r if r < 0.7 => 178,
        _ => 160,
    }
}

impl Segment for Load {
    fn name(&self) -> &'static str {
        "load"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let load = std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|text| one_minute(&text));
        let cpus = std::thread::available_parallelism().map_or(1, usize::from);
        Ok(load
            .map(|load| SegmentOut::new(format!("{load:.2}"), color(load, cpus)).icon("\u{f2db}")))
    }
}

hzksh_seg_common::segment_plugin!("load", Load);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_and_color() {
        assert_eq!(one_minute("0.52 0.58 0.59 1/389 12345\n"), Some(0.52));
        assert_eq!(color(1.0, 4), 70);
        assert_eq!(color(2.5, 4), 178);
        assert_eq!(color(4.0, 4), 160);
    }
}
