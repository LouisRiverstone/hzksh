//! `r` prompt segment: the R version inside an R project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn r_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "R", None, "R", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "r",
    "\u{f25d}",
    32,
    [".Rprofile", "renv.lock"],
    ["R", "r", "Rmd", "Rproj"],
    r_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_r_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &[".Rprofile"]));
    }
}
