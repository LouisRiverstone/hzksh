//! `elm` prompt segment: the Elm version inside an Elm project (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "elm", None, "elm", &["--version"])
}

hzksh_lang_common::lang_plugin!("elm", "\u{e62c}", 38, ["elm.json"], ["elm"], version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_its_projects() {
        assert!(applies_with(&plugin(), &["elm.json"]));
        assert!(!applies_with(&plugin(), &["README"]));
    }
}
