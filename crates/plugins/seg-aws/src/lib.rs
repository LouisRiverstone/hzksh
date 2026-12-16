//! `aws` prompt segment: the active AWS profile and its region, while a
//! command of an AWS tool is typed. Read from env vars and `~/.aws/config`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::PathBuf;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home, ini_value};

/// `aws`: the active profile (`AWS_VAULT`, `AWSUME_PROFILE`, `AWS_PROFILE`,
/// `AWS_DEFAULT_PROFILE`) and its region.
pub struct Aws;

/// The profile in use, in order of precedence.
pub fn aws_profile(env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    [
        "AWS_VAULT",
        "AWSUME_PROFILE",
        "AWS_PROFILE",
        "AWS_DEFAULT_PROFILE",
    ]
    .iter()
    .find_map(|name| env(name).filter(|value| !value.is_empty()))
}

impl Segment for Aws {
    fn name(&self) -> &'static str {
        "aws"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        aws_profile(ctx.env).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(profile) = aws_profile(ctx.env) else {
            return Ok(None);
        };
        let region = env(ctx, "AWS_REGION")
            .or_else(|| env(ctx, "AWS_DEFAULT_REGION"))
            .or_else(|| {
                let config = env(ctx, "AWS_CONFIG_FILE")
                    .map(PathBuf::from)
                    .or_else(|| home(ctx).map(|h| h.join(".aws/config")))?;
                let text = std::fs::read_to_string(config).ok()?;
                let section = match profile.as_str() {
                    "default" => "default".to_owned(),
                    name => format!("profile {name}"),
                };
                ini_value(&text, &section, "region")
            });
        let text = match region {
            Some(region) => format!("{profile} {region}"),
            None => profile,
        };
        Ok(Some(SegmentOut::new(text, 208).icon("\u{f270}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &[
            "aws",
            "awless",
            "cdk",
            "terraform",
            "tofu",
            "pulumi",
            "terragrunt",
        ]
    }
}

hzksh_seg_common::segment_plugin!("aws", Aws);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn aws_profile_and_region() {
        let home = temp("aws");
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::write(
            home.join(".aws/config"),
            "[default]\nregion = us-east-1\n\n[profile work]\n# comment\nregion = sa-east-1\noutput = json\n",
        )
        .unwrap();
        let home_text = home.display().to_string();
        assert_eq!(render(&Aws, &[("HOME", &home_text)]), None);
        assert_eq!(
            render(&Aws, &[("HOME", &home_text), ("AWS_PROFILE", "work")]).as_deref(),
            Some("work sa-east-1")
        );
        assert_eq!(
            render(
                &Aws,
                &[("HOME", &home_text), ("AWS_DEFAULT_PROFILE", "default")]
            )
            .as_deref(),
            Some("default us-east-1")
        );
        assert_eq!(
            render(
                &Aws,
                &[
                    ("AWS_VAULT", "vault"),
                    ("AWS_PROFILE", "work"),
                    ("AWS_REGION", "eu-west-1")
                ]
            )
            .as_deref(),
            Some("vault eu-west-1")
        );
        assert_eq!(render(&Aws, &[("AWS_PROFILE", "x")]).as_deref(), Some("x"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn shown_on_aws_tools() {
        assert!(Aws.show_on_command().contains(&"terraform"));
    }
}
