//! `duration` prompt segment: how long the last command took, when longer
//! than `[plugins.duration] threshold_ms` (default 3000).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::time::Duration;

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

/// How long the last command took, when above a threshold.
pub struct Elapsed {
    pub threshold: Duration,
}

pub fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let (days, hours, minutes, seconds) = (
        total / 86_400,
        total / 3600 % 24,
        total / 60 % 60,
        total % 60,
    );
    if total < 60 {
        let tenths = duration.subsec_millis() / 100;
        return match total < 10 && tenths > 0 {
            true => format!("{seconds}.{tenths}s"),
            false => format!("{seconds}s"),
        };
    }
    let parts = [(days, "d"), (hours, "h"), (minutes, "m"), (seconds, "s")];
    parts
        .iter()
        .skip_while(|(value, _)| *value == 0)
        .map(|(value, unit)| format!("{value}{unit}"))
        .collect::<Vec<_>>()
        .join(" ")
}

impl Segment for Elapsed {
    fn name(&self) -> &'static str {
        "duration"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.last_duration.is_some_and(|d| d >= self.threshold)
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = ctx.last_duration.map(format_duration);
        Ok(text.map(|text| {
            SegmentOut::new(text, 101).icon(hzksh_seg_common::hzksh_api::icons::DURATION)
        }))
    }
}

pub struct DurationPlugin;

impl Plugin for DurationPlugin {
    fn name(&self) -> &'static str {
        "duration"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let threshold = u64::try_from(config.int("threshold_ms", 3000)).unwrap_or(3000);
        registry.segment(Elapsed {
            threshold: Duration::from_millis(threshold),
        });
        Ok(())
    }
}

/// The plugin of the `duration` segment.
pub fn plugin() -> DurationPlugin {
    DurationPlugin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_compactly() {
        assert_eq!(format_duration(Duration::from_millis(3200)), "3.2s");
        assert_eq!(format_duration(Duration::from_secs(42)), "42s");
        assert_eq!(format_duration(Duration::from_secs(65)), "1m 5s");
        assert_eq!(
            format_duration(Duration::from_secs(3600 * 2 + 1)),
            "2h 0m 1s"
        );
        assert_eq!(format_duration(Duration::from_secs(90_000)), "1d 1h 0m 0s");
    }
}
