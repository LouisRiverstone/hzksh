//! `battery` prompt segment: charge and state of the first battery in
//! `/sys/class/power_supply`. Hidden on machines without one.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use std::path::Path;

pub struct Battery;

const POWER_SUPPLY: &str = "/sys/class/power_supply";

#[derive(Debug, PartialEq, Eq)]
pub struct Charge {
    pub percent: u8,
    pub status: String,
}

fn read(dir: &Path, name: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(name))
        .ok()
        .map(|text| text.trim().to_owned())
}

/// The first `type = Battery` supply under `root` that powers the machine
/// (`scope = Device` is a mouse or a headset).
pub fn charge(root: &Path) -> Option<Charge> {
    let mut supplies: Vec<_> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    supplies.sort();
    supplies.iter().find_map(|dir| {
        if read(dir, "type").as_deref() != Some("Battery")
            || read(dir, "scope").as_deref() == Some("Device")
        {
            return None;
        }
        let percent = read(dir, "capacity")?.parse().ok()?;
        let status = read(dir, "status").unwrap_or_default();
        Some(Charge { percent, status })
    })
}

/// Icon and color for a charge: charging green, low red, else yellow.
pub fn look(charge: &Charge) -> (&'static str, u8) {
    match (charge.status.as_str(), charge.percent) {
        ("Charging", _) => ("\u{f0084}", 70),
        ("Full", _) => ("\u{f0079}", 70),
        (_, 0..=19) => ("\u{f008e}", 160),
        (_, 20..=49) => ("\u{f007c}", 178),
        _ => ("\u{f0080}", 178),
    }
}

impl Segment for Battery {
    fn name(&self) -> &'static str {
        "battery"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        Path::new(POWER_SUPPLY).exists()
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(charge) = charge(Path::new(POWER_SUPPLY)) else {
            return Ok(None);
        };
        let (icon, color) = look(&charge);
        Ok(Some(
            SegmentOut::new(format!("{}%", charge.percent), color).icon(icon),
        ))
    }
}

hzksh_seg_common::segment_plugin!("battery", Battery);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::temp;

    use super::*;

    fn supply(root: &Path, name: &str, kind: &str, capacity: &str, status: &str) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        std::fs::write(dir.join("capacity"), format!("{capacity}\n")).unwrap();
        std::fs::write(dir.join("status"), format!("{status}\n")).unwrap();
    }

    #[test]
    fn first_battery_and_its_look() {
        let root = temp("battery");
        supply(&root, "AC", "Mains", "0", "");
        assert_eq!(charge(&root), None);
        supply(&root, "BAT0", "Battery", "15", "Discharging");
        let low = charge(&root).unwrap();
        assert_eq!(low.percent, 15);
        assert_eq!(look(&low).1, 160);
        assert_eq!(
            look(&Charge {
                percent: 15,
                status: "Charging".into()
            })
            .1,
            70
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_peripheral_is_not_the_machine_battery() {
        let root = temp("battery-device");
        supply(&root, "hidpp_battery_0", "Battery", "5", "Discharging");
        std::fs::write(root.join("hidpp_battery_0/scope"), "Device\n").unwrap();
        assert_eq!(charge(&root), None);
        std::fs::remove_dir_all(root).unwrap();
    }
}
