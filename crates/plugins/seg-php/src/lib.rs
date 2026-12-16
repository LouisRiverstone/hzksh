//! `php` prompt segment: the PHP version inside a Composer project, from a
//! phpenv or asdf pin, or `php -v` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managed_version;
use hzksh_lang_common::managers::PHPENV;

fn php_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "php", Some(&PHPENV), "php", &["-v"])
}

hzksh_lang_common::lang_plugin!(
    "php",
    "\u{e608}",
    99,
    ["composer.json"],
    ["php"],
    php_version
);

#[cfg(test)]
mod tests {
    use std::path::Path;

    use hzksh_lang_common::testing::{dir_ctx, segment_text};

    use super::*;

    #[test]
    fn missing_tool_hides_the_segment() {
        let dir = dir_ctx(&[(Path::new("/p"), &["composer.json"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[("PATH", "/nonexistent")]),
            None
        );
    }
}
