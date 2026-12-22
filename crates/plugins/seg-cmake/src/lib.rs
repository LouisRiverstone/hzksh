//! `cmake` prompt segment: the CMake version inside a CMake project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;

fn cmake_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "cmake", None, "cmake", &["--version"])
}

hzksh_lang_common::lang_plugin!(
    "cmake",
    "\u{e794}",
    32,
    ["CMakeLists.txt", "CMakePresets.json"],
    ["cmake"],
    cmake_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_cmake_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["CMakeLists.txt"]));
    }
}
