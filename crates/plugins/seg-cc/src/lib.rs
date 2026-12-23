//! `cc` prompt segment: the C or C++ compiler and its version (`gcc 13.2.0`,
//! `clang 18.1.3`) where there are C or C++ sources. `$CC` / `$CXX` pick the
//! compiler; cached per binary.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::{binary, env, first_version, run_version};

/// `clang 18.1.3` or `gcc 13.2.0` from what `cc --version` prints.
pub fn compiler(text: &str) -> Option<String> {
    let first = text.lines().next()?;
    let name = match first.to_lowercase().contains("clang") {
        true => "clang",
        false => "gcc",
    };
    Some(format!("{name} {}", first_version(first)?))
}

fn compiler_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let cpp = ["cpp", "cc", "cxx", "hpp"]
        .iter()
        .any(|ext| ctx.dir.has_ext_in_cwd(ext));
    let (var, default) = match cpp {
        true => ("CXX", "c++"),
        false => ("CC", "cc"),
    };
    let name = env(ctx, var).unwrap_or_else(|| default.to_owned());
    let path = binary(ctx, &name)?;
    ctx.versions.get_or_compute("cc", &path, &|| {
        compiler(&run_version(&path, &["--version"])?)
    })
}

hzksh_lang_common::lang_plugin!(
    "cc",
    "\u{e61e}",
    67,
    ["compile_commands.json"],
    ["c", "cpp", "cc", "cxx"],
    compiler_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn names_the_compiler() {
        let gcc = "cc (Ubuntu 13.2.0-23ubuntu4) 13.2.0\nCopyright";
        assert_eq!(compiler(gcc).as_deref(), Some("gcc 13.2.0"));
        let clang = "Ubuntu clang version 18.1.3 (1ubuntu1)\nTarget: x86_64";
        assert_eq!(compiler(clang).as_deref(), Some("clang 18.1.3"));
        assert!(applies_with(&plugin(), &["main.c"]));
        assert!(!applies_with(&plugin(), &["main.rs"]));
    }
}
