//! `wifi` prompt segment: the link quality of the wireless interface, as a
//! percent, from `/proc/net/wireless`. Hidden without Wi-Fi.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Wifi;

/// `(interface, percent)` of the first interface in `/proc/net/wireless`.
/// The link quality is out of 70 for most drivers.
pub fn signal(wireless: &str) -> Option<(String, u8)> {
    let line = wireless.lines().nth(2)?;
    let (name, rest) = line.split_once(':')?;
    let quality: f64 = rest
        .split_whitespace()
        .nth(1)?
        .trim_end_matches('.')
        .parse()
        .ok()?;
    let percent = (quality / 70.0 * 100.0).round().clamp(0.0, 100.0) as u8;
    Some((name.trim().to_owned(), percent))
}

impl Segment for Wifi {
    fn name(&self) -> &'static str {
        "wifi"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let signal = std::fs::read_to_string("/proc/net/wireless")
            .ok()
            .and_then(|text| signal(&text));
        let Some((_, percent)) = signal else {
            return Ok(None);
        };
        let color = match percent {
            0..=39 => 160,
            40..=69 => 178,
            _ => 68,
        };
        Ok(Some(
            SegmentOut::new(format!("{percent}%"), color).icon("\u{f05a9}"),
        ))
    }
}

hzksh_seg_common::segment_plugin!("wifi", Wifi);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_quality_as_percent() {
        let text = "Inter-| sta-|   Quality        |   Discarded packets\n \
                    face | tus | link level noise |  nwid  crypt   frag\n\
                    wlp2s0: 0000   56.  -54.  -256        0      0      0\n";
        assert_eq!(signal(text), Some(("wlp2s0".to_owned(), 80)));
        assert_eq!(signal("Inter-|\n face |\n"), None);
    }
}
