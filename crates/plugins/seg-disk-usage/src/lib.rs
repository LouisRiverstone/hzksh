//! `disk_usage` prompt segment: how full the filesystem of the current
//! directory is. `[plugins.disk_usage] warning` (default 90) turns it yellow,
//! `critical` (95) red; `only_warning = true` hides it below `warning`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

pub struct DiskUsage {
    pub warning: u8,
    pub critical: u8,
    pub only_warning: bool,
}

/// Percent used of a filesystem, as `df` counts it (blocks for root aside).
pub fn percent_used(blocks: u64, free: u64, available: u64) -> Option<u8> {
    let used = blocks.checked_sub(free)?;
    let usable = used + available;
    (usable > 0).then(|| ((used * 100).div_ceil(usable)).min(100) as u8)
}

impl DiskUsage {
    fn color(&self, percent: u8) -> u8 {
        match percent {
            p if p >= self.critical => 160,
            p if p >= self.warning => 178,
            _ => 35,
        }
    }
}

impl Segment for DiskUsage {
    fn name(&self) -> &'static str {
        "disk_usage"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.cwd().is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(cwd) = ctx.dir.cwd() else {
            return Ok(None);
        };
        let Ok(stat) = nix::sys::statvfs::statvfs(cwd) else {
            return Ok(None);
        };
        // u64 on Linux, u32 on macOS.
        #[allow(clippy::useless_conversion)]
        let (blocks, free, available) = (
            u64::from(stat.blocks()),
            u64::from(stat.blocks_free()),
            u64::from(stat.blocks_available()),
        );
        let percent = percent_used(blocks, free, available);
        let Some(percent) = percent.filter(|p| !self.only_warning || *p >= self.warning) else {
            return Ok(None);
        };
        Ok(Some(
            SegmentOut::new(format!("{percent}%"), self.color(percent)).icon("\u{f0a0}"),
        ))
    }
}

pub struct DiskUsagePlugin;

impl Plugin for DiskUsagePlugin {
    fn name(&self) -> &'static str {
        "disk_usage"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let percent =
            |key: &str, default: i64| u8::try_from(config.int(key, default)).unwrap_or(100);
        registry.segment(DiskUsage {
            warning: percent("warning", 90),
            critical: percent("critical", 95),
            only_warning: config.bool("only_warning", false),
        });
        Ok(())
    }
}

/// The plugin of the `disk_usage` segment.
pub fn plugin() -> DiskUsagePlugin {
    DiskUsagePlugin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_like_df() {
        assert_eq!(percent_used(1000, 400, 350), Some(64));
        assert_eq!(percent_used(1000, 0, 0), Some(100));
        assert_eq!(percent_used(0, 0, 0), None);
        let disk = DiskUsage {
            warning: 90,
            critical: 95,
            only_warning: false,
        };
        assert_eq!(disk.color(50), 35);
        assert_eq!(disk.color(92), 178);
        assert_eq!(disk.color(99), 160);
    }
}
