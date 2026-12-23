//! `sudo` prompt segment: an icon while sudo still remembers the password.
//! The shell notes when a `sudo` command last succeeded (`HZKSH_SUDO_AT`)
//! and forgets it on `sudo -k`; the icon stays for `[plugins.sudo_cached]
//! minutes` (15, sudo's usual timeout). sudo itself is never run, so nothing
//! lands in the system log.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

pub struct Sudo {
    minutes: u64,
}

/// Whether a `sudo` at `at` (seconds since 1970) is still remembered at `now`.
pub fn cached(at: u64, now: u64, minutes: u64) -> bool {
    now >= at && now - at < minutes * 60
}

impl Segment for Sudo {
    fn name(&self) -> &'static str {
        "sudo"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "HZKSH_SUDO_AT").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let at = env(ctx, "HZKSH_SUDO_AT").and_then(|at| at.parse::<u64>().ok());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let show = at.is_some_and(|at| cached(at, now, self.minutes));
        Ok(show.then(|| SegmentOut::new("sudo", 178).icon("\u{f0e7}")))
    }
}

/// Registers the segment with its timeout.
pub struct SudoCached;

impl Plugin for SudoCached {
    fn name(&self) -> &'static str {
        "sudo_cached"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let minutes = u64::try_from(config.int("minutes", 15)).unwrap_or(15);
        registry.segment(Sudo { minutes });
        Ok(())
    }
}

pub fn plugin() -> SudoCached {
    SudoCached
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembered_for_the_timeout() {
        assert!(cached(1000, 1000 + 60, 15));
        assert!(!cached(1000, 1000 + 15 * 60, 15));
        assert!(!cached(2000, 1000, 15));
    }
}
