//! `bazel` prompt segment: the Bazel version of a Bazel workspace, from
//! `.bazelversion` or the `bazel` on `$PATH` (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;
use hzksh_lang_common::managers::first_word;

fn bazel_version(ctx: &PromptCtx<'_>) -> Option<String> {
    ctx.dir
        .find_up(".bazelversion")
        .and_then(|root| first_word(&root.join(".bazelversion")))
        .or_else(|| managed_version(ctx, "bazel", None, "bazel", &["--version"]))
}

hzksh_lang_common::lang_plugin!(
    "bazel",
    "\u{e63a}",
    70,
    [
        "MODULE.bazel",
        "WORKSPACE",
        "WORKSPACE.bazel",
        ".bazelversion"
    ],
    [],
    bazel_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_in_workspaces() {
        assert!(applies_with(&plugin(), &["MODULE.bazel"]));
        assert!(!applies_with(&plugin(), &["BUILD.txt"]));
    }
}
