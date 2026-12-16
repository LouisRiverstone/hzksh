//! `aws_eb` prompt segment: the Elastic Beanstalk environment of the project
//! (`.elasticbeanstalk/config.yml`), while `eb` is typed.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct AwsEb;

/// `environment:` of the `branch-defaults` (first one) or `global` section.
pub fn eb_environment(config: &str) -> Option<String> {
    config.lines().find_map(|line| {
        let value = line.trim().strip_prefix("environment:")?.trim();
        let value = value.trim_matches(['"', '\'']);
        (!value.is_empty() && value != "null").then(|| value.to_owned())
    })
}

impl Segment for AwsEb {
    fn name(&self) -> &'static str {
        "aws_eb"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".elasticbeanstalk").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(project) = ctx.dir.find_up(".elasticbeanstalk") else {
            return Ok(None);
        };
        let config = std::fs::read_to_string(project.join(".elasticbeanstalk/config.yml")).ok();
        let name = config.and_then(|text| eb_environment(&text));
        Ok(name.map(|name| SegmentOut::new(name, 70).icon("\u{f270}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &["eb"]
    }
}

hzksh_seg_common::segment_plugin!("aws_eb", AwsEb);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_from_config() {
        let config = "branch-defaults:\n  main:\n    environment: api-prod\nglobal:\n  application_name: api\n";
        assert_eq!(eb_environment(config).as_deref(), Some("api-prod"));
        assert_eq!(
            eb_environment("branch-defaults:\n  main:\n    environment: null\n"),
            None
        );
    }
}
