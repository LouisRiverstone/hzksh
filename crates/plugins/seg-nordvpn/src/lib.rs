//! `nordvpn` prompt segment: shows while the NordVPN client is connected
//! (its `nordlynx` or `nordtun` interface is up).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::ipv4_interfaces;

pub struct NordVpn;

pub fn connected(interfaces: &[String]) -> bool {
    interfaces
        .iter()
        .any(|name| name == "nordlynx" || name.starts_with("nordtun"))
}

impl Segment for NordVpn {
    fn name(&self) -> &'static str {
        "nordvpn"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let names: Vec<String> = ipv4_interfaces()
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        Ok(connected(&names).then(|| SegmentOut::new("nordvpn", 39).icon("\u{f0582}")))
    }
}

hzksh_seg_common::segment_plugin!("nordvpn", NordVpn);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connected_through_its_interfaces() {
        assert!(connected(&["eth0".into(), "nordlynx".into()]));
        assert!(connected(&["nordtun".into()]));
        assert!(!connected(&["eth0".into(), "wg0".into()]));
    }
}
