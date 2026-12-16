//! `ruby` prompt segment: the Ruby version inside a Ruby project, from the
//! rvm install path, an rbenv/asdf pin, or `ruby -v` (cached).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::PromptCtx;
use hzksh_lang_common::managers::{RBENV, install_dir_version};
use hzksh_lang_common::{binary, managed_version};

fn ruby_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let ruby = binary(ctx, "ruby")?;
    install_dir_version(&ruby, "rubies", "ruby-")
        .or_else(|| managed_version(ctx, "ruby", Some(&RBENV), "ruby", &["-v"]))
}

hzksh_lang_common::lang_plugin!(
    "ruby",
    "\u{e791}",
    168,
    ["Gemfile", "Rakefile", ".ruby-version"],
    ["rb"],
    ruby_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, dir_ctx, fake_binary, segment_text, temp};

    use super::*;

    #[test]
    fn rbenv_shims_read_the_pin_not_the_binary() {
        let root = temp("rbenv");
        let home = root.join("home");
        let shims = home.join(".rbenv/shims");
        fake_binary(&shims.join("ruby"));
        let project = root.join("app");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(".ruby-version"), "3.3.1\n").unwrap();
        std::fs::write(home.join(".rbenv/version"), "3.1.0\n").unwrap();
        let path = shims.display().to_string();
        let home_text = home.display().to_string();
        let env = [("PATH", path.as_str()), ("HOME", home_text.as_str())];

        let in_project = dir_ctx(&[(&project, &["Gemfile", ".ruby-version"])]);
        assert_eq!(
            segment_text(&plugin(), &in_project, &env).as_deref(),
            Some("3.3.1")
        );

        let mut with_env = env.to_vec();
        with_env.push(("RBENV_VERSION", "3.2.4"));
        assert_eq!(
            segment_text(&plugin(), &in_project, &with_env).as_deref(),
            Some("3.2.4")
        );

        let global = dir_ctx(&[(&root, &["Gemfile"])]);
        assert_eq!(
            segment_text(&plugin(), &global, &env).as_deref(),
            Some("3.1.0")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_only_in_ruby_projects() {
        assert!(!applies_with(&plugin(), &["README"]));
        assert!(applies_with(&plugin(), &["Gemfile"]));
    }
}
