//! `java` prompt segment: the JDK version inside a Maven/Gradle project.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::{JENV, pinned};
use hzksh_lang_common::{binary, env, first_version, run_version};

/// `JAVA_VERSION="21.0.2"` in a JDK's `release` file.
pub fn release_version(jdk: &Path) -> Option<String> {
    let text = std::fs::read_to_string(jdk.join("release")).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))
        .map(|value| value.trim().trim_matches('"').to_owned())
}

/// jenv/asdf pin, else the `release` file of `JAVA_HOME` or of the JDK the
/// `java` on `$PATH` belongs to, else `java -version` (cached).
fn java_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let java = binary(ctx, "java");
    if let Some(pin) = java
        .as_deref()
        .and_then(|j| pinned(ctx, j, Some(&JENV), "java"))
    {
        return Some(pin);
    }
    if let Some(version) = env(ctx, "JAVA_HOME").and_then(|home| release_version(Path::new(&home)))
    {
        return Some(version);
    }
    let java = std::fs::canonicalize(java?).ok()?;
    let jdk: PathBuf = java.parent()?.parent()?.to_path_buf();
    release_version(&jdk).or_else(|| {
        ctx.versions.get_or_compute("java", &java, &|| {
            first_version(&run_version(&java, &["-version"])?)
        })
    })
}

hzksh_lang_common::lang_plugin!(
    "java",
    "\u{e738}",
    32,
    [
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        ".java-version"
    ],
    ["java"],
    java_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn version_from_the_jdk_release_file() {
        let root = temp("java");
        let jdk = root.join("jdk");
        std::fs::create_dir_all(&jdk).unwrap();
        std::fs::write(
            jdk.join("release"),
            "IMPLEMENTOR=\"Eclipse\"\nJAVA_VERSION=\"21.0.2\"\n",
        )
        .unwrap();
        let jdk_text = jdk.display().to_string();
        let dir = dir_ctx(&[(&root, &["pom.xml"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[("JAVA_HOME", jdk_text.as_str())]).as_deref(),
            Some("21.0.2")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_in_java_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["build.gradle.kts"]));
    }
}
