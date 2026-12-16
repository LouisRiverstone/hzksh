//! `go` prompt segment: the Go version inside a Go module, from a goenv or
//! asdf pin, or `go version` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;
use hzksh_lang_common::managers::GOENV;

fn go_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "go", Some(&GOENV), "golang", &["version"])
}

hzksh_lang_common::lang_plugin!(
    "go",
    "\u{e627}",
    37,
    ["go.mod", "go.work"],
    ["go"],
    go_version
);

#[cfg(test)]
mod tests {
    use std::path::Path;

    use hzksh_lang_common::testing::{dir_ctx, fake_binary, segment_text, temp, with_ctx};

    use super::*;

    #[test]
    fn applies_in_a_parent_module() {
        let go_dir = dir_ctx(&[(Path::new("/p"), &[]), (Path::new("/"), &["go.mod"])]);
        let lang = (plugin().lang)();
        with_ctx(&go_dir, &[], |ctx| {
            assert!(hzksh_api::Segment::applies(&lang, ctx))
        });
    }

    #[test]
    fn asdf_global_pin() {
        let root = temp("go-asdf");
        let home = root.join("home");
        let shims = home.join(".asdf/shims");
        fake_binary(&shims.join("go"));
        std::fs::write(home.join(".tool-versions"), "golang 1.22.1\n").unwrap();
        let path = shims.display().to_string();
        let home_text = home.display().to_string();
        let env = [("PATH", path.as_str()), ("HOME", home_text.as_str())];
        let dir = dir_ctx(&[(&root, &["go.mod"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &env).as_deref(),
            Some("1.22.1")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
