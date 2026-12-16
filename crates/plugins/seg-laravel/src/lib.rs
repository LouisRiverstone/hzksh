//! `laravel` prompt segment: the framework version installed in `vendor/`
//! of a project with an `artisan` file.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;

/// `const VERSION = '11.9.2';` in the installed framework.
fn laravel_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let project = ctx.dir.find_up("artisan")?;
    let file = project.join("vendor/laravel/framework/src/Illuminate/Foundation/Application.php");
    let text = std::fs::read_to_string(file).ok()?;
    text.lines().find_map(|line| {
        let value = line.trim().strip_prefix("const VERSION =")?.trim();
        Some(
            value
                .trim_end_matches(';')
                .trim_matches(['\'', '"'])
                .to_owned(),
        )
    })
}

hzksh_lang_common::lang_plugin!("laravel", "\u{e73f}", 161, ["artisan"], [], laravel_version);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, segment_text, temp};

    use super::*;

    #[test]
    fn version_from_the_installed_framework() {
        let root = temp("laravel");
        std::fs::write(root.join("artisan"), "").unwrap();
        let framework = root.join("vendor/laravel/framework/src/Illuminate/Foundation");
        std::fs::create_dir_all(&framework).unwrap();
        std::fs::write(
            framework.join("Application.php"),
            "<?php\nclass Application\n{\n    const VERSION = '11.9.2';\n}\n",
        )
        .unwrap();
        let dir = dir_ctx(&[(&root.join("app"), &[]), (&root, &["artisan"])]);
        assert_eq!(
            segment_text(&plugin(), &dir, &[]).as_deref(),
            Some("11.9.2")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_with_artisan() {
        assert!(!applies_with(&plugin(), &["composer.json"]));
        assert!(applies_with(&plugin(), &["artisan"]));
    }
}
