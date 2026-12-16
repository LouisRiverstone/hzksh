//! `lua` prompt segment: the Lua version inside a Lua project, from a
//! luaenv or asdf pin, or `lua -v` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;
use hzksh_lang_common::managers::LUAENV;

fn lua_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "lua", Some(&LUAENV), "lua", &["-v"])
}

hzksh_lang_common::lang_plugin!(
    "lua",
    "\u{e620}",
    32,
    [".lua-version"],
    ["lua", "rockspec"],
    lua_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_lua_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["init.lua"]));
    }
}
