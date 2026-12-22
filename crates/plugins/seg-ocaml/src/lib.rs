//! `ocaml` prompt segment: the OCaml version inside an OCaml project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn ocaml_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "ocaml", None, "ocaml", &["-vnum"])
}

hzksh_lang_common::lang_plugin!(
    "ocaml",
    "\u{e67a}",
    166,
    ["dune-project", "dune", ".merlin"],
    ["ml", "mli", "opam"],
    ocaml_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_ocaml_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["dune-project"]));
    }
}
