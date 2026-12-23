//! `maven` prompt segment: the Maven version of a Maven project, from its
//! wrapper or the `mvn` on `$PATH` (cached per binary).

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

fn maven_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let wrapper = ctx.dir.find_up("pom.xml").and_then(|root| {
        std::fs::read_to_string(root.join(".mvn/wrapper/maven-wrapper.properties")).ok()
    });
    wrapper
        .and_then(|text| wrapper_version(&text, "apache-maven-"))
        .or_else(|| managed_version(ctx, "mvn", None, "maven", &["--version"]))
}

hzksh_lang_common::lang_plugin!("maven", "\u{e674}", 124, ["pom.xml"], [], maven_version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn version_from_the_wrapper() {
        let text = "distributionUrl=https://repo.maven.apache.org/maven2/org/apache/maven/apache-maven/3.9.6/apache-maven-3.9.6-bin.zip\n";
        assert_eq!(
            wrapper_version(text, "apache-maven-").as_deref(),
            Some("3.9.6")
        );
        assert!(applies_with(&plugin(), &["pom.xml"]));
    }
}
