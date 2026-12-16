//! `timewarrior` prompt segment: while Timewarrior tracks time, its tags and
//! how long the interval has run. Read from the newest month file in the
//! database (`TIMEWARRIORDB`, default `~/.timewarrior` or
//! `~/.local/share/timewarrior`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use std::path::{Path, PathBuf};
use std::time::Duration;

use hzksh_seg_common::{env, home};

pub struct Timewarrior;

fn database(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    if let Some(dir) = env(ctx, "TIMEWARRIORDB") {
        return Some(PathBuf::from(dir));
    }
    let home = home(ctx)?;
    [
        home.join(".timewarrior"),
        home.join(".local/share/timewarrior"),
    ]
    .into_iter()
    .find(|dir| dir.join("data").is_dir())
}

/// The newest `YYYY-MM.data` file.
fn newest_data_file(db: &Path) -> Option<PathBuf> {
    std::fs::read_dir(db.join("data"))
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "data"))
        .max()
}

/// An open interval: `inc 20240501T080000Z # tag "two words"` (a closed one
/// has `- <end>` after the start). Gives the start and the tags.
pub fn open_interval(text: &str) -> Option<(jiff::Timestamp, Vec<String>)> {
    let line = text.lines().rev().find(|line| !line.trim().is_empty())?;
    let rest = line.strip_prefix("inc ")?;
    let (times, tags) = rest.split_once(" # ").unwrap_or((rest, ""));
    let times = times.trim();
    if times.contains(" - ") {
        return None;
    }
    let start = jiff::civil::DateTime::strptime("%Y%m%dT%H%M%SZ", times).ok()?;
    let start = start.to_zoned(jiff::tz::TimeZone::UTC).ok()?.timestamp();
    Some((start, parse_tags(tags)))
}

fn parse_tags(text: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() {
        let (tag, after) = match rest.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"').unwrap_or((quoted, "")),
            None => rest.split_once(' ').unwrap_or((rest, "")),
        };
        if !tag.is_empty() {
            tags.push(tag.to_owned());
        }
        rest = after.trim_start();
    }
    tags
}

/// `1h 05m` or `12m`.
pub fn elapsed(duration: Duration) -> String {
    let minutes = duration.as_secs() / 60;
    match minutes / 60 {
        0 => format!("{minutes}m"),
        hours => format!("{hours}h {:02}m", minutes % 60),
    }
}

impl Segment for Timewarrior {
    fn name(&self) -> &'static str {
        "timewarrior"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        database(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let interval = database(ctx)
            .and_then(|db| newest_data_file(&db))
            .and_then(|file| std::fs::read_to_string(file).ok())
            .and_then(|text| open_interval(&text));
        let Some((start, tags)) = interval else {
            return Ok(None);
        };
        let running = jiff::Timestamp::now().duration_since(start);
        let running = Duration::try_from(running).unwrap_or_default();
        let text = match tags.is_empty() {
            true => elapsed(running),
            false => format!("{} {}", tags.join(", "), elapsed(running)),
        };
        Ok(Some(SegmentOut::new(text, 110).icon("\u{f051f}")))
    }
}

hzksh_seg_common::segment_plugin!("timewarrior", Timewarrior);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_and_closed_intervals() {
        let text = "inc 20240501T080000Z - 20240501T090000Z # old\ninc 20240501T100000Z # hzksh \"code review\"\n";
        let (start, tags) = open_interval(text).unwrap();
        assert_eq!(start.to_string(), "2024-05-01T10:00:00Z");
        assert_eq!(tags, ["hzksh", "code review"]);
        assert!(open_interval("inc 20240501T080000Z - 20240501T090000Z\n").is_none());
        assert!(open_interval("").is_none());
    }

    #[test]
    fn elapsed_time() {
        assert_eq!(elapsed(Duration::from_secs(12 * 60 + 30)), "12m");
        assert_eq!(elapsed(Duration::from_secs(3900)), "1h 05m");
    }
}
