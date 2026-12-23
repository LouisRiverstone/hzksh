//! `dart` prompt segment: the Dart SDK version inside a Dart project (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "dart", None, "dart", &["--version"])
}

hzksh_lang_common::lang_plugin!("dart", "\u{e64c}", 31, ["pubspec.yaml"], ["dart"], version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_its_projects() {
        assert!(applies_with(&plugin(), &["pubspec.yaml"]));
        assert!(!applies_with(&plugin(), &["README"]));
    }
}
