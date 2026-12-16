//! `ip` prompt segment: the IPv4 address of the interface that holds the
//! default route (`/proc/net/route`), or of `[plugins.ip] interface`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};
use hzksh_seg_common::ipv4_interfaces;

pub struct Ip {
    /// A fixed interface; empty follows the default route.
    pub interface: String,
}

/// Interface of the default route with the lowest metric.
pub fn default_route_interface(route_table: &str) -> Option<String> {
    route_table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let (iface, destination, metric) = (fields.first()?, fields.get(1)?, fields.get(6)?);
            (*destination == "00000000")
                .then(|| (metric.parse::<u32>().unwrap_or(u32::MAX), *iface))
        })
        .min()
        .map(|(_, iface)| iface.to_owned())
}

impl Segment for Ip {
    fn name(&self) -> &'static str {
        "ip"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let wanted = match self.interface.is_empty() {
            true => std::fs::read_to_string("/proc/net/route")
                .ok()
                .and_then(|table| default_route_interface(&table)),
            false => Some(self.interface.clone()),
        };
        let Some(wanted) = wanted else {
            return Ok(None);
        };
        let ip = ipv4_interfaces()
            .into_iter()
            .find(|(name, _)| *name == wanted)
            .map(|(_, ip)| ip.to_string());
        Ok(ip.map(|ip| SegmentOut::new(ip, 38).icon("\u{f0200}")))
    }
}

pub struct IpPlugin;

impl Plugin for IpPlugin {
    fn name(&self) -> &'static str {
        "ip"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.segment(Ip {
            interface: config.str("interface", "").to_owned(),
        });
        Ok(())
    }
}

/// The plugin of the `ip` segment.
pub fn plugin() -> IpPlugin {
    IpPlugin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_route_with_lowest_metric() {
        let table = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\n\
                     wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\n\
                     eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\n\
                     eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\n";
        assert_eq!(default_route_interface(table).as_deref(), Some("eth0"));
        assert_eq!(default_route_interface("Iface\tDestination\n"), None);
    }
}
