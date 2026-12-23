//! `gleam` prompt segment: the Gleam version inside a Gleam project (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "gleam", None, "gleam", &["--version"])
}

hzksh_lang_common::lang_plugin!("gleam", "\u{f005}", 212, ["gleam.toml"], ["gleam"], version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_its_projects() {
        assert!(applies_with(&plugin(), &["gleam.toml"]));
        assert!(!applies_with(&plugin(), &["README"]));
    }
}
