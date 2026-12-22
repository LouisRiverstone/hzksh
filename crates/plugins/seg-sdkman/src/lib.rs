//! `sdkman` prompt segment: the candidates a project's `.sdkmanrc` pins
//! (`java 21.0.2-tem`).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Sdkman;

/// `java=21.0.2-tem` lines as `java 21.0.2-tem`, joined.
pub fn pins(text: &str) -> Option<String> {
    let pins: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(tool, version)| format!("{} {}", tool.trim(), version.trim()))
        .collect();
    (!pins.is_empty()).then(|| pins.join(" "))
}

impl Segment for Sdkman {
    fn name(&self) -> &'static str {
        "sdkman"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".sdkmanrc").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = ctx
            .dir
            .find_up(".sdkmanrc")
            .and_then(|dir| std::fs::read_to_string(dir.join(".sdkmanrc")).ok());
        Ok(text
            .as_deref()
            .and_then(pins)
            .map(|text| SegmentOut::new(text, 69).icon("\u{f487}")))
    }
}

hzksh_seg_common::segment_plugin!("sdkman", Sdkman);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_skip_comments() {
        assert_eq!(
            pins("# tools\njava=21.0.2-tem\ngradle=8.5\n").as_deref(),
            Some("java 21.0.2-tem gradle 8.5")
        );
        assert_eq!(pins("# nothing\n"), None);
    }
}
