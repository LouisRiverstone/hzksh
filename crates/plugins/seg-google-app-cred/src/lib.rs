//! `google_app_cred` prompt segment: the account of the service-account key in
//! `GOOGLE_APPLICATION_CREDENTIALS` (`client_email` without the domain), while
//! a Google Cloud tool is typed.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct GoogleAppCred;

/// `name` of `name@project.iam.gserviceaccount.com`, else the project id.
pub fn credential_text(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let email = value
        .get("client_email")
        .and_then(serde_json::Value::as_str);
    if let Some((account, _)) = email.and_then(|e| e.split_once('@')) {
        return Some(account.to_owned());
    }
    value
        .get("project_id")
        .or_else(|| value.get("quota_project_id"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
}

impl Segment for GoogleAppCred {
    fn name(&self) -> &'static str {
        "google_app_cred"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        env(ctx, "GOOGLE_APPLICATION_CREDENTIALS").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = env(ctx, "GOOGLE_APPLICATION_CREDENTIALS")
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|json| credential_text(&json));
        Ok(text.map(|text| SegmentOut::new(text, 32).icon("\u{f1a0}")))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &[
            "terraform",
            "tofu",
            "pulumi",
            "terragrunt",
            "gcloud",
            "gsutil",
        ]
    }
}

hzksh_seg_common::segment_plugin!("google_app_cred", GoogleAppCred);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_or_project() {
        let key = r#"{"type": "service_account", "project_id": "p1", "client_email": "deployer@p1.iam.gserviceaccount.com"}"#;
        assert_eq!(credential_text(key).as_deref(), Some("deployer"));
        let user = r#"{"type": "authorized_user", "quota_project_id": "p2"}"#;
        assert_eq!(credential_text(user).as_deref(), Some("p2"));
        assert_eq!(credential_text("not json"), None);
    }
}
