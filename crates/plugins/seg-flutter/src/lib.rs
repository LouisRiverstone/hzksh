//! `flutter` prompt segment: the Flutter SDK a project pins with fvm
//! (`.fvmrc`, or the older `.fvm/fvm_config.json`). `flutter --version` is
//! too slow to run.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::read_json;

fn flutter_version(ctx: &PromptCtx<'_>) -> Option<String> {
    if let Some(dir) = ctx.dir.find_up(".fvmrc") {
        let json = read_json(&dir.join(".fvmrc"))?;
        return json.get("flutter")?.as_str().map(str::to_owned);
    }
    let dir = ctx.dir.find_up(".fvm")?;
    let json = read_json(&dir.join(".fvm/fvm_config.json"))?;
    json.get("flutterSdkVersion")?.as_str().map(str::to_owned)
}

hzksh_lang_common::lang_plugin!(
    "flutter",
    "\u{e798}",
    38,
    [".fvmrc", ".fvm"],
    [],
    flutter_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn version_from_fvm_files() {
        let root = temp("flutter");
        std::fs::write(root.join(".fvmrc"), r#"{"flutter": "3.22.1"}"#).unwrap();
        let dir = dir_ctx(&[(&root, &[".fvmrc"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("3.22.1")
        );

        std::fs::remove_file(root.join(".fvmrc")).unwrap();
        std::fs::create_dir_all(root.join(".fvm")).unwrap();
        std::fs::write(
            root.join(".fvm/fvm_config.json"),
            r#"{"flutterSdkVersion": "3.10.0"}"#,
        )
        .unwrap();
        let legacy = dir_ctx(&[(&root, &[".fvm"])]);
        assert_eq!(
            segment_text(&plugin(), &legacy, &[]).as_deref(),
            Some("3.10.0")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_with_fvm() {
        assert!(!applies_with(&plugin(), &["pubspec.yaml"]));
        assert!(applies_with(&plugin(), &[".fvmrc"]));
    }
}
