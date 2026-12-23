//! `media` prompt segment: the track playing in a media player (artist and
//! title, cut to 32 characters), asked to `playerctl`. Not in the default
//! prompt; add `"media"` to `left` or `right`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Media;

const LONGEST: usize = 32;

/// `Playing|Artist - Title` → the track, cut; nothing when paused or stopped.
pub fn track(line: &str) -> Option<String> {
    let (status, track) = line.trim().split_once('|')?;
    let track = track.trim().trim_start_matches("- ").trim();
    if status != "Playing" || track.is_empty() {
        return None;
    }
    Some(match track.chars().count() > LONGEST {
        true => format!("{}…", track.chars().take(LONGEST - 1).collect::<String>()),
        false => track.to_owned(),
    })
}

impl Segment for Media {
    fn name(&self) -> &'static str {
        "media"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let out = std::process::Command::new("playerctl")
            .args(["metadata", "--format", "{{status}}|{{artist}} - {{title}}"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok();
        let line = out.map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
        Ok(line
            .as_deref()
            .and_then(track)
            .map(|track| SegmentOut::new(track, 141).icon("\u{f001}")))
    }
}

hzksh_seg_common::segment_plugin!("media", Media);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_while_playing() {
        assert_eq!(
            track("Playing|Artist - Song\n").as_deref(),
            Some("Artist - Song")
        );
        assert_eq!(track("Playing| - Song").as_deref(), Some("Song"));
        assert_eq!(track("Paused|Artist - Song"), None);
        let long = format!("Playing|{}", "a".repeat(40));
        assert_eq!(track(&long).unwrap().chars().count(), 32);
    }
}
