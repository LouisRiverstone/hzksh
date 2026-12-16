//! Cloud prompt segments: `aws`, `kube`, `gcloud`.
//!
//! As in powerlevel10k, each one shows only while a command of its tool is
//! being typed (`kubectl`, `aws`, `gcloud`...). Values come from env vars and
//! the tools' own config files, never from running the tools.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod files;

use std::path::PathBuf;

pub use files::{gcloud_project, ini_value, kube_context, short_cluster};
use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};

fn env(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

fn home(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "HOME").map(PathBuf::from)
}

/// `aws`: the active profile (`AWS_VAULT`, `AWSUME_PROFILE`, `AWS_PROFILE`,
/// `AWS_DEFAULT_PROFILE`) and its region.
pub struct Aws;

/// The profile in use, in powerlevel10k's order of precedence.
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

/// `kube`: the current kubeconfig context (its cluster name when it is a
/// GKE/EKS one) and namespace when not `default`.
pub struct Kube;

fn kubeconfigs(ctx: &PromptCtx<'_>) -> Vec<PathBuf> {
    match env(ctx, "KUBECONFIG") {
        Some(list) => std::env::split_paths(&list).collect(),
        None => home(ctx)
            .map(|h| vec![h.join(".kube/config")])
            .unwrap_or_default(),
    }
}

impl Segment for Kube {
    fn name(&self) -> &'static str {
        "kube"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "KUBECONFIG").is_some() || env(ctx, "HOME").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let texts: Vec<String> = kubeconfigs(ctx)
            .iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .collect();
        let Some(context) = kube_context(&texts) else {
            return Ok(None);
        };
        let mut text = context
            .cluster
            .as_deref()
            .and_then(short_cluster)
            .unwrap_or(context.name);
        if let Some(namespace) = context.namespace.filter(|ns| ns != "default") {
            text = format!("{text}/{namespace}");
        }
        Ok(Some(SegmentOut::new(text, 134).icon("\u{2388}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &[
            "kubectl",
            "helm",
            "kubens",
            "kubectx",
            "oc",
            "istioctl",
            "kogito",
            "k9s",
            "helmfile",
            "flux",
            "fluxctl",
            "stern",
            "kubeseal",
            "skaffold",
            "kubent",
            "kubecolor",
            "cmctl",
            "sparkctl",
        ]
    }
}

/// `gcloud`: the project of the active gcloud configuration.
pub struct Gcloud;

fn gcloud_dir(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "CLOUDSDK_CONFIG")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".config/gcloud")))
}

impl Segment for Gcloud {
    fn name(&self) -> &'static str {
        "gcloud"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ["CLOUDSDK_CORE_PROJECT", "CLOUDSDK_CONFIG", "HOME"]
            .iter()
            .any(|name| env(ctx, name).is_some())
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        if let Some(project) = env(ctx, "CLOUDSDK_CORE_PROJECT") {
            return Ok(Some(SegmentOut::new(project, 32).icon("\u{f1a0}")));
        }
        let Some(dir) = gcloud_dir(ctx) else {
            return Ok(None);
        };
        let project = gcloud_project(&dir, env(ctx, "CLOUDSDK_ACTIVE_CONFIG_NAME"));
        Ok(project.map(|p| SegmentOut::new(p, 32).icon("\u{f1a0}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &["gcloud", "gcs", "gsutil"]
    }
}

/// One plugin per segment, so each can be turned off in `[plugins]`.
macro_rules! segment_plugin {
    ($plugin:ident, $name:literal, $segment:expr) => {
        pub struct $plugin;

        impl Plugin for $plugin {
            fn name(&self) -> &'static str {
                $name
            }
            fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
                registry.segment($segment);
                Ok(())
            }
        }
    };
}

segment_plugin!(AwsPlugin, "aws", Aws);
segment_plugin!(KubePlugin, "kube", Kube);
segment_plugin!(GcloudPlugin, "gcloud", Gcloud);

/// Every plugin of this crate.
pub fn all() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(AwsPlugin),
        Box::new(KubePlugin),
        Box::new(GcloudPlugin),
    ]
}

#[cfg(test)]
mod tests;
