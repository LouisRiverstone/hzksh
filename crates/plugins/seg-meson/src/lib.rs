//! `meson` prompt segment: the Meson version inside a Meson project (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "meson", None, "meson", &["--version"])
}

hzksh_lang_common::lang_plugin!("meson", "\u{f0ad}", 66, ["meson.build"], [], version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_its_projects() {
        assert!(applies_with(&plugin(), &["meson.build"]));
        assert!(!applies_with(&plugin(), &["README"]));
    }
}
