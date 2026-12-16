//! `vpn_ip` prompt segment: the IPv4 address of a VPN interface (WireGuard,
//! OpenVPN tun/tap, PPP, Tailscale, ZeroTier, NordLynx...), when one is up.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::ipv4_interfaces;

pub struct VpnIp;

/// Interface name prefixes that VPN clients create.
const VPN_PREFIXES: [&str; 10] = [
    "wg",
    "tun",
    "tap",
    "ppp",
    "utun",
    "tailscale",
    "zt",
    "nordlynx",
    "nordtun",
    "proton",
];

pub fn is_vpn(interface: &str) -> bool {
    VPN_PREFIXES
        .iter()
        .any(|prefix| interface.starts_with(prefix))
}

impl Segment for VpnIp {
    fn name(&self) -> &'static str {
        "vpn_ip"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let ip = ipv4_interfaces()
            .into_iter()
            .find(|(name, _)| is_vpn(name))
            .map(|(_, ip)| ip.to_string());
        Ok(ip.map(|ip| SegmentOut::new(ip, 81).icon("\u{f0582}")))
    }
}

hzksh_seg_common::segment_plugin!("vpn_ip", VpnIp);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpn_interface_names() {
        for name in ["wg0", "tun0", "tailscale0", "nordlynx", "ppp0"] {
            assert!(is_vpn(name), "{name}");
        }
        for name in ["eth0", "wlan0", "docker0", "lo"] {
            assert!(!is_vpn(name), "{name}");
        }
    }
}
