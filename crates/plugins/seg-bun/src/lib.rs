//! `bun` prompt segment: the Bun version inside a Bun project, from
//! `bun --version` (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::{binary, run_version};

fn bun_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let bun = binary(ctx, "bun")?;
    ctx.versions
        .get_or_compute("bun", &bun, &|| run_version(&bun, &["--version"]))
}

hzksh_lang_common::lang_plugin!(
    "bun",
    "bun",
    180,
    ["bun.lock", "bun.lockb", "bunfig.toml"],
    [],
    bun_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_bun_projects() {
        assert!(!applies_with(&plugin(), &["package.json"]));
        assert!(applies_with(&plugin(), &["bun.lock"]));
    }
}
