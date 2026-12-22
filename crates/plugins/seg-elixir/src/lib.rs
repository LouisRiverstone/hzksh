//! `elixir` prompt segment: the Elixir version inside a Mix project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::pinned;
use hzksh_lang_common::{binary, run_version};

/// `elixir --version` prints the Erlang line first: the version is on the
/// `Elixir 1.15.7 (compiled with ...)` line.
pub fn parse_version(text: &str) -> Option<String> {
    let line = text.lines().find(|line| line.starts_with("Elixir "))?;
    hzksh_lang_common::first_version(line)
}

fn elixir_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let path = binary(ctx, "elixir")?;
    if let Some(pin) = pinned(ctx, &path, None, "elixir") {
        return Some(pin);
    }
    ctx.versions.get_or_compute("elixir", &path, &|| {
        parse_version(&run_version(&path, &["--version"])?)
    })
}

hzksh_lang_common::lang_plugin!(
    "elixir",
    "\u{e62d}",
    99,
    ["mix.exs"],
    ["ex", "exs"],
    elixir_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_elixir_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["mix.exs"]));
    }

    #[test]
    fn version_is_read_from_the_elixir_line() {
        let text =
            "Erlang/OTP 26 [erts-14.1] [64-bit]\n\nElixir 1.15.7 (compiled with Erlang/OTP 26)";
        assert_eq!(parse_version(text).as_deref(), Some("1.15.7"));
    }
}
