//! `perl` prompt segment: the Perl version inside a Perl project, from
//! perlbrew, a plenv/asdf pin, or `perl -v` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::{PLENV, install_dir_version};
use hzksh_lang_common::{binary, env, managed_version};

/// perlbrew's `PERLBREW_PERL` or install path, plenv/asdf pin, else `perl -v`.
fn perl_version(ctx: &PromptCtx<'_>) -> Option<String> {
    if let Some(perl) = env(ctx, "PERLBREW_PERL") {
        return Some(perl.strip_prefix("perl-").unwrap_or(&perl).to_owned());
    }
    let perl = binary(ctx, "perl")?;
    install_dir_version(&perl, "perls", "perl-")
        .or_else(|| managed_version(ctx, "perl", Some(&PLENV), "perl", &["-v"]))
}

hzksh_lang_common::lang_plugin!(
    "perl",
    "\u{e769}",
    67,
    ["cpanfile", "Makefile.PL", "Build.PL", ".perl-version"],
    ["pl", "pm"],
    perl_version
);

#[cfg(test)]
mod tests {
    use std::path::Path;

    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text};

    use super::*;

    #[test]
    fn perlbrew_names_the_version() {
        assert_eq!(
            install_dir_version(
                Path::new("/h/perl5/perlbrew/perls/perl-5.38.2/bin/perl"),
                "perls",
                "perl-"
            )
            .as_deref(),
            Some("5.38.2")
        );
        let dir = dir_ctx(&[(Path::new("/p"), &["cpanfile"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[("PERLBREW_PERL", "perl-5.36.0")]).as_deref(),
            Some("5.36.0")
        );
    }

    #[test]
    fn applies_only_in_perl_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["cpanfile"]));
    }
}
