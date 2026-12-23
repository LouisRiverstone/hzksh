//! `odin` prompt segment: the Odin release (`dev-2024-01`) inside an Odin
//! project, cached per binary.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::{binary, run_version};

/// `odin version dev-2024-01:5f1f6ab` → `dev-2024-01`.
pub fn release(text: &str) -> Option<String> {
    let after = text.split("version").nth(1)?.trim();
    let release = after.split([':', ' ', '\n']).next()?;
    (!release.is_empty()).then(|| release.to_owned())
}

fn odin_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let path = binary(ctx, "odin")?;
    ctx.versions.get_or_compute("odin", &path, &|| {
        release(&run_version(&path, &["version"])?)
    })
}

hzksh_lang_common::lang_plugin!(
    "odin",
    "\u{f0e7}",
    33,
    ["ols.json", "odinfmt.json"],
    ["odin"],
    odin_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn release_from_the_version_line() {
        assert_eq!(
            release("odin version dev-2024-01:5f1f6ab\n").as_deref(),
            Some("dev-2024-01")
        );
        assert!(applies_with(&plugin(), &["main.odin"]));
    }
}
