//! `time` prompt segment: the wall clock, in `[plugins.time] format`
//! (strftime, default `%H:%M:%S`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

/// Wall clock.
pub struct Clock {
    pub format: String,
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

pub struct TimePlugin;

impl Plugin for TimePlugin {
    fn name(&self) -> &'static str {
        "time"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.segment(Clock {
            format: config.str("format", "%H:%M:%S").to_owned(),
        });
        Ok(())
    }
}

/// The plugin of the `time` segment.
pub fn plugin() -> TimePlugin {
    TimePlugin
}

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn formats_the_clock() {
        let clock = Clock {
            format: "%H:%M".to_owned(),
        };
        let text = render(&clock, &[]).unwrap();
        assert_eq!(text.len(), 5, "{text}");
        assert_eq!(&text[2..3], ":");
    }
}
