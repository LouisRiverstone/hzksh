//! `wifi` prompt segment: the network name (SSID) and the link quality of
//! the wireless interface, as a percent, from `/proc/net/wireless`. Hidden
//! without Wi-Fi.
//!
//! The kernel does not expose the SSID in a file: it is asked of `iw` (or
//! `iwgetid`, or `nmcli`) at most every 30 s. `[plugins.wifi] ssid = false`
//! shows only the percent.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side, find_program,
};

/// How long a looked-up SSID is reused.
const SSID_TTL: Duration = Duration::from_secs(30);

/// The interface, the SSID found for it and when.
type SsidCache = Option<(String, Option<String>, Instant)>;

#[derive(Default)]
pub struct Wifi {
    /// Show the network name before the percent.
    pub ssid: bool,
    cache: Mutex<SsidCache>,
}

impl Wifi {
    pub fn new(ssid: bool) -> Self {
        Self {
            ssid,
            cache: Mutex::new(None),
        }
    }

    /// The SSID of `interface`, looked up again after [`SSID_TTL`].
    fn ssid_of(&self, interface: &str, path_var: &str) -> Option<String> {
        let mut cache = self.cache.lock().ok()?;
        if let Some((cached, ssid, at)) = cache.as_ref()
            && cached == interface
            && at.elapsed() < SSID_TTL
        {
            return ssid.clone();
        }
        let ssid = lookup_ssid(interface, path_var);
        *cache = Some((interface.to_owned(), ssid.clone(), Instant::now()));
        ssid
    }
}

/// The SSID in `iw dev <if> link` output (`\tSSID: home`).
pub fn ssid_from_iw(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix("SSID:"))
        .map(|ssid| ssid.trim().to_owned())
        .filter(|ssid| !ssid.is_empty())
}

/// The active network in `nmcli -t -f active,ssid dev wifi` output
/// (`yes:home`).
pub fn ssid_from_nmcli(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix("yes:"))
        .map(|ssid| ssid.replace("\\:", ":"))
        .filter(|ssid| !ssid.is_empty())
}

fn output(program: &Path, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn lookup_ssid(interface: &str, path_var: &str) -> Option<String> {
    if let Some(iw) = find_program(path_var, "iw") {
        return output(&iw, &["dev", interface, "link"]).and_then(|t| ssid_from_iw(&t));
    }
    if let Some(iwgetid) = find_program(path_var, "iwgetid") {
        let text = output(&iwgetid, &[interface, "-r"])?;
        return Some(text.trim().to_owned()).filter(|s| !s.is_empty());
    }
    let nmcli = find_program(path_var, "nmcli")?;
    let args = [
        "-t",
        "-f",
        "active,ssid",
        "dev",
        "wifi",
        "list",
        "--rescan",
        "no",
    ];
    output(&nmcli, &args).and_then(|t| ssid_from_nmcli(&t))
}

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
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let signal = std::fs::read_to_string("/proc/net/wireless")
            .ok()
            .and_then(|text| signal(&text));
        let Some((interface, percent)) = signal else {
            return Ok(None);
        };
        let ssid = match self.ssid {
            true => self.ssid_of(&interface, &env(ctx, "PATH").unwrap_or_default()),
            false => None,
        };
        let text = match ssid {
            Some(ssid) => format!("{ssid} {percent}%"),
            None => format!("{percent}%"),
        };
        let color = match percent {
            0..=39 => 160,
            40..=69 => 178,
            _ => 68,
        };
        Ok(Some(SegmentOut::new(text, color).icon("\u{f05a9}")))
    }
}

/// The plugin that registers the `wifi` segment.
pub struct SegmentPlugin;

pub fn plugin() -> SegmentPlugin {
    SegmentPlugin
}

impl Plugin for SegmentPlugin {
    fn name(&self) -> &'static str {
        "wifi"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.segment(Wifi::new(config.bool("ssid", true)));
        Ok(())
    }
}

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

    #[test]
    fn ssid_from_tools() {
        let iw = "Connected to aa:bb (on wlp2s0)\n\tSSID: Casa 5G\n\tfreq: 5180\n";
        assert_eq!(ssid_from_iw(iw).as_deref(), Some("Casa 5G"));
        assert_eq!(ssid_from_iw("Not connected.\n"), None);
        let nmcli = "no:Neighbor\nyes:Office\\:2\n";
        assert_eq!(ssid_from_nmcli(nmcli).as_deref(), Some("Office:2"));
        assert_eq!(ssid_from_nmcli("no:x\n"), None);
    }
}
