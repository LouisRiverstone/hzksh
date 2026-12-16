//! `dotnet` prompt segment: the .NET SDK a project pins in `global.json`,
//! else `dotnet --version`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::{managed_version, read_json};

fn dotnet_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let pinned = ctx.dir.find_up("global.json").and_then(|dir| {
        let json = read_json(&dir.join("global.json"))?;
        json.get("sdk")?.get("version")?.as_str().map(str::to_owned)
    });
    pinned.or_else(|| managed_version(ctx, "dotnet", None, "dotnet-core", &["--version"]))
}

hzksh_lang_common::lang_plugin!(
    "dotnet",
    "\u{e77f}",
    134,
    ["global.json", "Directory.Build.props"],
    ["csproj", "fsproj", "vbproj", "sln", "slnx"],
    dotnet_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn sdk_from_global_json() {
        let root = temp("dotnet");
        std::fs::write(
            root.join("global.json"),
            r#"{"sdk": {"version": "8.0.204", "rollForward": "latestFeature"}}"#,
        )
        .unwrap();
        let dir = dir_ctx(&[(&root.join("src"), &[]), (&root, &["global.json"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("8.0.204")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_to_project_files() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["App.csproj"]));
    }
}
