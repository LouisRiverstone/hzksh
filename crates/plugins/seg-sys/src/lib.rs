//! System prompt segments: `status`, `duration`, `jobs`, `time`, `context`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::time::Duration;

use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

pub struct Sys;

impl Plugin for Sys {
    fn name(&self) -> &'static str {
        "sys"
    }

    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let threshold = u64::try_from(config.int("duration_threshold_ms", 3000)).unwrap_or(3000);
        registry.segment(Status);
        registry.segment(Elapsed {
            threshold: Duration::from_millis(threshold),
        });
        registry.segment(Jobs);
        registry.segment(Clock {
            format: config.str("time_format", "%H:%M:%S").to_owned(),
        });
        registry.segment(Context);
        Ok(())
    }
}

/// Exit status of the last command, shown only on failure.
struct Status;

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
        Ok(Some(SegmentOut::new(format!("✘{text}"), 160)))
    }
}

/// How long the last command took, when above a threshold.
struct Elapsed {
    threshold: Duration,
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
        Ok(text.map(|text| SegmentOut::new(text, 101).icon("")))
    }
}

/// Background jobs of this shell.
struct Jobs;

impl Segment for Jobs {
    fn name(&self) -> &'static str {
        "jobs"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.jobs > 0
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = match ctx.jobs {
            1 => String::new(),
            n => n.to_string(),
        };
        Ok(Some(SegmentOut::new(text, 70).icon("")))
    }
}

/// Wall clock.
struct Clock {
    format: String,
}

impl Segment for Clock {
    fn name(&self) -> &'static str {
        "time"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let now = jiff::Zoned::now();
        Ok(Some(SegmentOut::new(
            now.strftime(&self.format).to_string(),
            66,
        )))
    }
}

/// `user@host`, only over SSH or as root (as powerlevel10k does).
struct Context;

impl Segment for Context {
    fn name(&self) -> &'static str {
        "context"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        let env = ctx.env;
        env("SSH_CONNECTION").is_some() || env("USER").as_deref() == Some("root")
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let env = ctx.env;
        let user = env("USER").unwrap_or_default();
        let host = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
        let color = if user == "root" { 178 } else { 180 };
        Ok(Some(SegmentOut::new(
            format!("{user}@{}", host.trim()),
            color,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_like_p10k() {
        assert_eq!(format_duration(Duration::from_millis(3200)), "3.2s");
        assert_eq!(format_duration(Duration::from_secs(42)), "42s");
        assert_eq!(format_duration(Duration::from_secs(65)), "1m 5s");
        assert_eq!(
            format_duration(Duration::from_secs(3600 * 2 + 1)),
            "2h 0m 1s"
        );
        assert_eq!(format_duration(Duration::from_secs(90_000)), "1d 1h 0m 0s");
    }

    #[test]
    fn signals_are_named() {
        assert_eq!(signal_name(130), Some("INT"));
        assert_eq!(signal_name(1), None);
    }
}
