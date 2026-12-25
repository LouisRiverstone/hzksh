//! `haskell` prompt segment: the Stack resolver of `stack.yaml`, else
//! `ghc --numeric-version` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn haskell_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let from_stack = ctx.dir.find_up("stack.yaml").and_then(|dir| {
        let text = std::fs::read_to_string(dir.join("stack.yaml")).ok()?;
        text.lines().find_map(|line| {
            let value = line
                .strip_prefix("resolver:")
                .or_else(|| line.strip_prefix("snapshot:"))?;
            let value = value.split(" #").next().unwrap_or(value);
            Some(value.trim().trim_matches(['"', '\'']).to_owned())
        })
    });
    from_stack.or_else(|| managed_version(ctx, "ghc", None, "haskell", &["--numeric-version"]))
}

hzksh_lang_common::lang_plugin!(
    "haskell",
    "\u{e777}",
    172,
    ["stack.yaml", "cabal.project"],
    ["cabal", "hs"],
    haskell_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn resolver_from_stack_yaml() {
        let root = temp("haskell");
        std::fs::write(
            root.join("stack.yaml"),
            "resolver: lts-22.7\npackages:\n- .\n",
        )
        .unwrap();
        let dir = dir_ctx(&[(&root, &["stack.yaml"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("lts-22.7")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_in_haskell_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["Main.hs"]));
    }

    #[test]
    fn a_comment_is_not_part_of_the_resolver() {
        let root = temp("haskell-comment");
        std::fs::write(root.join("stack.yaml"), "resolver: lts-22.7 # pinned\n").unwrap();
        let dir = dir_ctx(&[(&root, &["stack.yaml"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("lts-22.7")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
