//! `kotlin` prompt segment: the Kotlin version beside Kotlin sources, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn kotlin_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "kotlin", None, "kotlin", &["-version"])
}

hzksh_lang_common::lang_plugin!("kotlin", "\u{e634}", 99, [], ["kt", "kts"], kotlin_version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_kotlin_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["main.kt"]));
    }
}
