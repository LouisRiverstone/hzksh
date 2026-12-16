//! `package` prompt segment: `name@version` of the nearest `package.json`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::read_json;

fn package_text(ctx: &PromptCtx<'_>) -> Option<String> {
    let dir = ctx.dir.find_up("package.json")?;
    let json = read_json(&dir.join("package.json"))?;
    let name = json.get("name")?.as_str()?;
    let version = json.get("version")?.as_str()?;
    Some(format!("{name}@{version}"))
}

hzksh_lang_common::lang_plugin!(
    "package",
    "\u{f487}",
    117,
    ["package.json"],
    [],
    package_text
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn top_level_name_and_version() {
        let root = temp("package");
        std::fs::write(
            root.join("package.json"),
            r#"{"name": "web-app", "version": "1.4.0", "repository": {"name": "other"}}"#,
        )
        .unwrap();
        let dir = dir_ctx(&[(&root, &["package.json"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("web-app@1.4.0")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_with_package_json() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["package.json"]));
    }
}
