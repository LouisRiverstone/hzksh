//! `gcloud` prompt segment: the project of the active gcloud configuration,
//! while `gcloud` or `gsutil` is typed. Read from the gcloud config files.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home, ini_value};

/// Project of the active gcloud configuration: `active` (from
/// `CLOUDSDK_ACTIVE_CONFIG_NAME`), else `active_config`, else `default`.
pub fn gcloud_project(dir: &Path, active: Option<String>) -> Option<String> {
    let name = active
        .or_else(|| {
            let text = std::fs::read_to_string(dir.join("active_config")).ok()?;
            Some(text.trim().to_owned()).filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "default".to_owned());
    let config = std::fs::read_to_string(dir.join(format!("configurations/config_{name}"))).ok()?;
    ini_value(&config, "core", "project")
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

hzksh_seg_common::segment_plugin!("gcloud", Gcloud);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn gcloud_project_of_active_config() {
        let home = temp("gcloud");
        let dir = home.join(".config/gcloud");
        std::fs::create_dir_all(dir.join("configurations")).unwrap();
        std::fs::write(dir.join("active_config"), "work\n").unwrap();
        std::fs::write(
            dir.join("configurations/config_work"),
            "[core]\naccount = me@example.com\nproject = billing-prod\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("configurations/config_other"),
            "[core]\nproject = other\n",
        )
        .unwrap();
        let home_text = home.display().to_string();
        assert_eq!(
            render(&Gcloud, &[("HOME", &home_text)]).as_deref(),
            Some("billing-prod")
        );
        assert_eq!(
            render(
                &Gcloud,
                &[
                    ("HOME", &home_text),
                    ("CLOUDSDK_ACTIVE_CONFIG_NAME", "other")
                ]
            )
            .as_deref(),
            Some("other")
        );
        assert_eq!(
            render(&Gcloud, &[("CLOUDSDK_CORE_PROJECT", "env-proj")]).as_deref(),
            Some("env-proj")
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn shown_on_gcloud_tools() {
        assert!(Gcloud.show_on_command().contains(&"gsutil"));
    }
}
