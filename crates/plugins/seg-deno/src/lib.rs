//! `deno` prompt segment: the Deno version inside a Deno project (`deno.json`), from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn deno_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "deno", None, "deno", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "deno",
    "\u{e7c0}",
    30,
    ["deno.json", "deno.jsonc", "deno.lock"],
    [],
    deno_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_deno_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["deno.json"]));
    }
}
