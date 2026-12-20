//! `rust` prompt segment: the version of the toolchain that applies in a
//! Rust project (`RUSTUP_TOOLCHAIN`, `rust-toolchain(.toml)`, rustup's
//! default), cached per real `rustc` binary.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};

use hzksh_api::PromptCtx;
use hzksh_lang_common::{binary, first_version, run_version_with};

/// The `rustc` of the toolchain that applies here: `RUSTUP_TOOLCHAIN`, a
/// `rust-toolchain(.toml)` file, then rustup's default. The proxy in
/// `~/.cargo/bin` never changes, so the real binary is the cache key.
pub fn toolchain_rustc(
    rustup_home: &Path,
    project: Option<&Path>,
    env_toolchain: Option<String>,
) -> Option<PathBuf> {
    let from_file = project.and_then(|dir| {
        let text = std::fs::read_to_string(dir.join("rust-toolchain.toml"))
            .or_else(|_| std::fs::read_to_string(dir.join("rust-toolchain")))
            .ok()?;
        toolchain_channel(&text)
    });
    let from_settings = || {
        let text = std::fs::read_to_string(rustup_home.join("settings.toml")).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("default_toolchain"))
            .map(|rest| {
                rest.trim_start_matches([' ', '='])
                    .trim()
                    .trim_matches('"')
                    .to_owned()
            })
    };
    let wanted = env_toolchain.or(from_file).or_else(from_settings)?;
    let toolchains = std::fs::read_dir(rustup_home.join("toolchains")).ok()?;
    let dir = toolchains.flatten().map(|e| e.path()).find(|path| {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        name == wanted || name.starts_with(&format!("{wanted}-"))
    })?;
    Some(dir.join("bin/rustc"))
}

/// Channel of a `rust-toolchain` file, plain or TOML (`channel = "1.80"`).
pub fn toolchain_channel(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.contains('=') {
        return text
            .lines()
            .next()
            .map(str::to_owned)
            .filter(|l| !l.is_empty());
    }
    text.lines()
        .find_map(|line| line.trim().strip_prefix("channel"))
        .map(|rest| {
            rest.trim_start_matches([' ', '='])
                .trim()
                .trim_matches('"')
                .to_owned()
        })
}

fn rust_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let env = ctx.env;
    let rustup_home = env("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".rustup")));
    let project = ctx.dir.find_up("Cargo.toml");
    let rustc = rustup_home
        .and_then(|home| toolchain_rustc(&home, project, env("RUSTUP_TOOLCHAIN")))
        .filter(|path| path.exists())
        .or_else(|| binary(ctx, "rustc"))?;
    ctx.versions.get_or_compute("rust", &rustc, &|| {
        // Through rustup's proxy, a toolchain the project pins but that is
        // not installed would be downloaded (over 1 GB) just to draw the
        // prompt.
        run_version_with(&rustc, &["--version"], &[("RUSTUP_AUTO_INSTALL", "0")])
            .and_then(|out| first_version(&out))
    })
}

hzksh_lang_common::lang_plugin!(
    "rust",
    "\u{e7a8}",
    37,
    ["Cargo.toml", "rust-toolchain", "rust-toolchain.toml"],
    ["rs"],
    rust_version
);

#[cfg(test)]
mod tests {
    use hzksh_lang_common::testing::{applies_with, temp};

    use super::*;

    #[test]
    fn toolchain_files_and_defaults() {
        assert_eq!(
            toolchain_channel("[toolchain]\nchannel = \"1.80.0\"\n").as_deref(),
            Some("1.80.0")
        );
        assert_eq!(toolchain_channel("nightly\n").as_deref(), Some("nightly"));

        let rustup = temp("rustup");
        for name in [
            "stable-x86_64-unknown-linux-gnu",
            "1.80.0-x86_64-unknown-linux-gnu",
        ] {
            std::fs::create_dir_all(rustup.join("toolchains").join(name).join("bin")).unwrap();
        }
        std::fs::write(
            rustup.join("settings.toml"),
            "default_toolchain = \"stable-x86_64-unknown-linux-gnu\"\n",
        )
        .unwrap();
        let project = temp("rust-project");

        let default = toolchain_rustc(&rustup, Some(&project), None).unwrap();
        assert!(default.ends_with("stable-x86_64-unknown-linux-gnu/bin/rustc"));

        std::fs::write(
            project.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.80.0\"\n",
        )
        .unwrap();
        let pinned = toolchain_rustc(&rustup, Some(&project), None).unwrap();
        assert!(pinned.ends_with("1.80.0-x86_64-unknown-linux-gnu/bin/rustc"));

        let forced = toolchain_rustc(&rustup, Some(&project), Some("stable".into())).unwrap();
        assert!(forced.ends_with("stable-x86_64-unknown-linux-gnu/bin/rustc"));

        std::fs::remove_dir_all(rustup).unwrap();
        std::fs::remove_dir_all(project).unwrap();
    }

    #[test]
    fn applies_to_rust_files_and_projects() {
        assert!(!applies_with(&plugin(), &["notes.txt"]));
        assert!(applies_with(&plugin(), &["main.rs"]));
        assert!(applies_with(&plugin(), &["Cargo.toml"]));
    }
}
