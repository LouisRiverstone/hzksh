//! `julia` prompt segment: the Julia version inside a Julia project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn julia_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "julia", None, "julia", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "julia",
    "\u{e624}",
    133,
    ["JuliaProject.toml", "Manifest.toml"],
    ["jl"],
    julia_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_julia_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["JuliaProject.toml"]));
    }
}
