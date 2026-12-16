//! `swap` prompt segment: swap in use (`SwapTotal - SwapFree` in
//! `/proc/meminfo`); hidden when no swap is in use.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::human_bytes;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Swap;

/// A `/proc/meminfo` field, in bytes.
pub fn meminfo_bytes(meminfo: &str, field: &str) -> Option<u64> {
    meminfo.lines().find_map(|line| {
        let rest = line.strip_prefix(field)?.strip_prefix(':')?;
        let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
        Some(kib * 1024)
    })
}

/// Swap in use, `None` without swap.
pub fn swap_used(meminfo: &str) -> Option<u64> {
    let total = meminfo_bytes(meminfo, "SwapTotal")?;
    let free = meminfo_bytes(meminfo, "SwapFree")?;
    Some(total.saturating_sub(free)).filter(|used| *used > 0)
}

impl Segment for Swap {
    fn name(&self) -> &'static str {
        "swap"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let used = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| swap_used(&text));
        Ok(used.map(|used| SegmentOut::new(human_bytes(used), 96).icon("\u{f0fb4}")))
    }
}

hzksh_seg_common::segment_plugin!("swap", Swap);

#[cfg(test)]
mod tests {
    use super::*;

    const MEMINFO: &str = "MemTotal:       16000000 kB\nMemFree:  100 kB\nMemAvailable:    3355443 kB\nSwapTotal:       2097152 kB\nSwapFree:        1048576 kB\n";

    #[test]
    fn swap_in_use() {
        assert_eq!(swap_used(MEMINFO), Some(1_073_741_824));
        assert_eq!(swap_used("SwapTotal: 0 kB\nSwapFree: 0 kB\n"), None);
    }
}
