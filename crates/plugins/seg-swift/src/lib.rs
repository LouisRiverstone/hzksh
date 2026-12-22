//! `swift` prompt segment: the Swift version inside a Swift package, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::pinned;
use hzksh_lang_common::{binary, run_version};

/// The number after `Swift version`: some builds print the driver's own
/// version before it.
pub fn parse_version(text: &str) -> Option<String> {
    let at = text.find("Swift version ")?;
    hzksh_lang_common::first_version(&text[at..])
}

fn swift_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let path = binary(ctx, "swift")?;
    if let Some(pin) = pinned(ctx, &path, None, "swift") {
        return Some(pin);
    }
    ctx.versions.get_or_compute("swift", &path, &|| {
        parse_version(&run_version(&path, &["--version"])?)
    })
}

hzksh_lang_common::lang_plugin!(
    "swift",
    "\u{e755}",
    208,
    ["Package.swift"],
    ["swift"],
    swift_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_swift_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["Package.swift"]));
    }

    #[test]
    fn version_skips_the_driver_version() {
        let text = "swift-driver version: 1.87.3 Apple Swift version 5.9.2 (swiftlang-5.9.2.2.56)";
        assert_eq!(parse_version(text).as_deref(), Some("5.9.2"));
        assert_eq!(
            parse_version("Swift version 5.10 (swift-5.10-RELEASE)").as_deref(),
            Some("5.10")
        );
    }
}
