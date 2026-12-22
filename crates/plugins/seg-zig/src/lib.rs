//! `zig` prompt segment: the Zig version inside a Zig project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn zig_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "zig", None, "zig", &["version"])
}

hzksh_lang_common::lang_plugin!(
    "zig",
    "\u{e6a9}",
    172,
    ["build.zig", "build.zig.zon"],
    ["zig"],
    zig_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_zig_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["build.zig"]));
    }
}
