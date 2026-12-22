//! `nim` prompt segment: the Nim version inside a Nim project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn nim_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "nim", None, "nim", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "nim",
    "\u{e677}",
    214,
    ["nim.cfg", "config.nims"],
    ["nim", "nimble"],
    nim_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_nim_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["nim.cfg"]));
    }
}
