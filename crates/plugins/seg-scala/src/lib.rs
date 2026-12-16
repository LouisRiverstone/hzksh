//! `scala` prompt segment: the Scala version a build declares, or a
//! scalaenv/asdf pin. `scala` itself never runs: it starts a JVM.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::binary;
use hzksh_lang_common::managers::{SCALAENV, pinned};

/// `scalaVersion := "3.3.1"` in `build.sbt`.
pub fn sbt_scala_version(text: &str) -> Option<String> {
    text.lines()
        .filter(|line| line.contains("scalaVersion") && line.contains(":="))
        .find_map(|line| {
            let value = line.split(":=").nth(1)?.trim();
            let value = value.strip_prefix('"')?;
            Some(value[..value.find('"')?].to_owned())
        })
}

fn scala_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let from_build = ctx
        .dir
        .find_up("build.sbt")
        .and_then(|dir| sbt_scala_version(&std::fs::read_to_string(dir.join("build.sbt")).ok()?));
    from_build.or_else(|| {
        let scala = binary(ctx, "scala")?;
        pinned(ctx, &scala, Some(&SCALAENV), "scala")
    })
}

hzksh_lang_common::lang_plugin!(
    "scala",
    "\u{e737}",
    160,
    ["build.sbt", ".scala-version"],
    ["scala", "sc"],
    scala_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn version_from_build_sbt() {
        let root = temp("scala");
        std::fs::write(
            root.join("build.sbt"),
            "name := \"x\"\nThisBuild / scalaVersion := \"3.3.3\"\n",
        )
        .unwrap();
        let dir = dir_ctx(&[(&root, &["build.sbt"])]);
        assert_eq!(segment_text(&plugin(), &dir, &[]).as_deref(), Some("3.3.3"));
        assert_eq!(sbt_scala_version("name := \"x\""), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_in_scala_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["build.sbt"]));
    }
}
