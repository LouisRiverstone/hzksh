//! `temperature` prompt segment: the CPU temperature, shown only at or above
//! `[plugins.temperature] above` (70 °C). Red from `hot` (85 °C).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

pub struct Temperature {
    above: i64,
    hot: i64,
}

/// Sensors that measure the CPU package, by the name the kernel gives them.
const CPU_SENSORS: [&str; 4] = ["coretemp", "k10temp", "zenpower", "cpu_thermal"];

/// The hottest CPU reading in degrees: from the CPU's hwmon sensor, else
/// the thermal zones.
fn cpu_celsius() -> Option<i64> {
    let millis = |path: &Path| {
        std::fs::read_to_string(path)
            .ok()?
            .trim()
            .parse::<i64>()
            .ok()
    };
    let hwmon = std::fs::read_dir("/sys/class/hwmon")
        .ok()?
        .flatten()
        .find_map(|entry| {
            let name = std::fs::read_to_string(entry.path().join("name")).ok()?;
            CPU_SENSORS
                .contains(&name.trim())
                .then(|| millis(&entry.path().join("temp1_input")))?
        });
    let reading = hwmon.or_else(|| {
        std::fs::read_dir("/sys/class/thermal")
            .ok()?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("thermal_zone")
            })
            .filter_map(|entry| millis(&entry.path().join("temp")))
            .max()
    })?;
    Some(reading / 1000)
}

/// What to draw for `celsius`: nothing below `above`.
pub fn shown(celsius: i64, above: i64, hot: i64) -> Option<(String, u8)> {
    (celsius >= above).then(|| {
        let color = if celsius >= hot { 160 } else { 178 };
        (format!("{celsius}°C"), color)
    })
}

impl Segment for Temperature {
    fn name(&self) -> &'static str {
        "temperature"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let drawn = cpu_celsius().and_then(|celsius| shown(celsius, self.above, self.hot));
        Ok(drawn.map(|(text, color)| SegmentOut::new(text, color).icon("\u{f2c9}")))
    }
}

pub struct TemperaturePlugin;

impl Plugin for TemperaturePlugin {
    fn name(&self) -> &'static str {
        "temperature"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.segment(Temperature {
            above: config.int("above", 70),
            hot: config.int("hot", 85),
        });
        Ok(())
    }
}

pub fn plugin() -> TemperaturePlugin {
    TemperaturePlugin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_above_the_limit() {
        assert_eq!(shown(55, 70, 85), None);
        assert_eq!(shown(72, 70, 85), Some(("72°C".to_owned(), 178)));
        assert_eq!(shown(90, 70, 85), Some(("90°C".to_owned(), 160)));
    }
}
