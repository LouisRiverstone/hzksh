//! `gradle` prompt segment: the Gradle version of a Gradle project, from its
//! wrapper (no JVM started) or the `gradle` on `$PATH` (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::{first_version, managed_version};

/// The version in a wrapper's `distributionUrl`: `.../gradle-8.5-bin.zip`
/// with `prefix` `gradle-` gives `8.5`.
pub fn wrapper_version(text: &str, prefix: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("distributionUrl"))?;
    let file = line.rsplit('/').next()?;
    first_version(file.strip_prefix(prefix)?)
}

fn gradle_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let wrapper = ctx.dir.find_up("gradle").and_then(|root| {
        std::fs::read_to_string(root.join("gradle/wrapper/gradle-wrapper.properties")).ok()
    });
    wrapper
        .and_then(|text| wrapper_version(&text, "gradle-"))
        .or_else(|| managed_version(ctx, "gradle", None, "gradle", &["--version"]))
}

hzksh_lang_common::lang_plugin!(
    "gradle",
    "\u{e660}",
    66,
    [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts"
    ],
    [],
    gradle_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn version_from_the_wrapper() {
        let text = "distributionBase=GRADLE_USER_HOME\ndistributionUrl=https\\://services.gradle.org/distributions/gradle-8.5-bin.zip\n";
        assert_eq!(wrapper_version(text, "gradle-").as_deref(), Some("8.5"));
        assert!(applies_with(&plugin(), &["build.gradle.kts"]));
        assert!(!applies_with(&plugin(), &["pom.xml"]));
    }
}
