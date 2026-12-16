//! `ram` prompt segment: available memory (`MemAvailable` in
//! `/proc/meminfo`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::human_bytes;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Ram;

/// A `/proc/meminfo` field, in bytes.
pub fn meminfo_bytes(meminfo: &str, field: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix(field)?.strip_prefix(':')?;
        let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
        Some(kib * 1024)
    })
}

impl Segment for Ram {
    fn name(&self) -> &'static str {
        "ram"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let free = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| meminfo_bytes(&text, "MemAvailable"));
        Ok(free.map(|free| SegmentOut::new(human_bytes(free), 66).icon("\u{efc5}")))
    }
}

hzksh_seg_common::segment_plugin!("ram", Ram);

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       16000000 kB\nMemFree:  100 kB\nMemAvailable:    3355443 kB\nSwapTotal:       2097152 kB\nSwapFree:        1048576 kB\n";

    #[test]
    fn available_memory() {
        assert_eq!(meminfo_bytes(MEMINFO, "MemAvailable"), Some(3_435_973_632));
        assert_eq!(
            human_bytes(meminfo_bytes(MEMINFO, "MemAvailable").unwrap()),
            "3.2G"
        );
        assert_eq!(meminfo_bytes(MEMINFO, "Missing"), None);
    }
}
