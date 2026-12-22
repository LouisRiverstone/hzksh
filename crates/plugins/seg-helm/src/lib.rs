//! `helm` prompt segment: the Helm version inside a chart (`Chart.yaml`) or helmfile, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn helm_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "helm", None, "helm", &["version", "--short"])
}

hzksh_lang_common::lang_plugin!(
    "helm",
    "\u{f0833}",
    32,
    ["Chart.yaml", "helmfile.yaml"],
    [],
    helm_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_helm_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["Chart.yaml"]));
    }
}
