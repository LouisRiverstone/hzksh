//! `crystal` prompt segment: the Crystal version inside a Crystal project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn crystal_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "crystal", None, "crystal", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "crystal",
    "\u{e62f}",
    251,
    ["shard.yml"],
    ["cr"],
    crystal_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_crystal_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["shard.yml"]));
    }
}
