//! `azure` prompt segment: the default subscription of the Azure CLI, while a
//! command of an Azure tool is typed. Read from `azureProfile.json`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home};

pub struct Azure;

/// Name of the subscription marked `isDefault` in an `azureProfile.json`.
pub fn default_subscription(json: &str) -> Option<String> {
    // The CLI writes the file with a UTF-8 BOM.
    let value: serde_json::Value =
        serde_json::from_str(json.trim_start_matches('\u{feff}')).ok()?;
    value
        .get("subscriptions")?
        .as_array()?
        .iter()
        .find(|sub| sub.get("isDefault").and_then(serde_json::Value::as_bool) == Some(true))?
        .get("name")?
        .as_str()
        .map(str::to_owned)
}

impl Segment for Azure {
    fn name(&self) -> &'static str {
        "azure"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "AZURE_CONFIG_DIR").is_some() || env(ctx, "HOME").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let dir = env(ctx, "AZURE_CONFIG_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| home(ctx).map(|h| h.join(".azure")));
        let name = dir
            .and_then(|dir| std::fs::read_to_string(dir.join("azureProfile.json")).ok())
            .and_then(|json| default_subscription(&json));
        Ok(name.map(|name| SegmentOut::new(name, 32).icon("\u{ebd8}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &["az", "terraform", "tofu", "pulumi", "terragrunt"]
    }
}

hzksh_seg_common::segment_plugin!("azure", Azure);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn default_subscription_from_the_profile() {
        let dir = temp("azure");
        std::fs::write(
            dir.join("azureProfile.json"),
            "\u{feff}{\"subscriptions\": [{\"name\": \"dev\", \"isDefault\": false}, {\"name\": \"prod\", \"isDefault\": true}]}",
        )
        .unwrap();
        let dir_text = dir.display().to_string();
        assert_eq!(
            render(&Azure, &[("AZURE_CONFIG_DIR", &dir_text)]).as_deref(),
            Some("prod")
        );
        assert_eq!(render(&Azure, &[("HOME", "/nonexistent")]), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
