//! `ts` prompt segment: the TypeScript version a project installed, read
//! from `node_modules/typescript/package.json` next to its `tsconfig.json`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::package_version;

fn ts_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let project = ctx.dir.find_up("tsconfig.json")?;
    package_version(&project.join("node_modules/typescript/package.json"))
}

hzksh_lang_common::lang_plugin!("ts", "\u{e628}", 32, ["tsconfig.json"], [], ts_version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn typescript_version_from_node_modules() {
        let project = temp("ts");
        std::fs::create_dir_all(project.join("node_modules/typescript")).unwrap();
        std::fs::write(
            project.join("node_modules/typescript/package.json"),
            "{\n  \"name\": \"typescript\",\n  \"version\" : \"5.6.3\"\n}",
        )
        .unwrap();
        let dir = dir_ctx(&[(&project.join("src"), &[]), (&project, &["tsconfig.json"])]);
        assert_eq!(segment_text(&plugin(), &dir, &[]).as_deref(), Some("5.6.3"));
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn applies_only_with_a_tsconfig() {
        assert!(!applies_with(&plugin(), &["package.json"]));
        assert!(applies_with(&plugin(), &["tsconfig.json"]));
    }
}
