//! `erlang` prompt segment: the Erlang/OTP release inside a rebar3 or erlang.mk project, from an asdf pin or the
//! tool itself (cached per binary).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::pinned;
use hzksh_lang_common::{binary, run_version};

/// Prints the OTP release (`26`) and stops the runtime.
const OTP_RELEASE: &str = "io:put_chars(erlang:system_info(otp_release)), halt().";

/// The release `erl` printed: digits only, else not a release.
pub fn otp_release(text: &str) -> Option<String> {
    let text = text.trim().trim_matches('"');
    (!text.is_empty() && text.chars().all(|c| c.is_ascii_digit())).then(|| text.to_owned())
}

fn erlang_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let path = binary(ctx, "erl")?;
    if let Some(pin) = pinned(ctx, &path, None, "erlang") {
        return Some(pin);
    }
    ctx.versions.get_or_compute("erlang", &path, &|| {
        otp_release(&run_version(&path, &["-noshell", "-eval", OTP_RELEASE])?)
    })
}

hzksh_lang_common::lang_plugin!(
    "erlang",
    "\u{e7b1}",
    125,
    ["rebar.config", "erlang.mk"],
    ["erl"],
    erlang_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::applies_with;

    use super::*;

    #[test]
    fn applies_only_in_erlang_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["rebar.config"]));
    }

    #[test]
    fn release_is_digits_only() {
        assert_eq!(otp_release("26\n").as_deref(), Some("26"));
        assert_eq!(otp_release("{error,x}"), None);
    }
}
