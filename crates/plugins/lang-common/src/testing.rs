//! Test helpers for the language crates: a fake prompt context, temporary
//! directories and fake binaries. Not part of the plugin API.
#![doc(hidden)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use hzksh_api::{DirCtx, PromptCtx, Segment, VersionCache};

use crate::LangPlugin;

/// Computes every time: tests see each version read.
pub struct NoCache;

impl VersionCache for NoCache {
    fn get_or_compute(
        &self,
        _: &str,
        _: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String> {
        compute()
    }
}

/// A fresh directory under the system temp dir, unique per process.
pub fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-lang-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Directory levels from the cwd up, each with the names it holds.
pub fn dir_ctx(levels: &[(&Path, &[&str])]) -> DirCtx {
    DirCtx {
        levels: levels
            .iter()
            .map(|(path, names)| {
                let names: HashSet<OsString> = names.iter().map(OsString::from).collect();
                (path.to_path_buf(), names)
            })
            .collect(),
    }
}

/// Runs `run` with a prompt context over `dir` and the `env` pairs.
pub fn with_ctx<T>(dir: &DirCtx, env: &[(&str, &str)], run: impl FnOnce(&PromptCtx<'_>) -> T) -> T {
    let lookup = |name: &str| {
        env.iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| (*v).to_owned())
    };
    let ctx = PromptCtx {
        dir,
        env: &lookup,
        last_status: 0,
        last_duration: None,
        jobs: 0,
        versions: &NoCache,
    };
    run(&ctx)
}

/// An executable file standing for a shim or a real binary.
pub fn fake_binary(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// What `plugin`'s segment shows, or `None` when it does not apply.
pub fn segment_text(plugin: &LangPlugin, dir: &DirCtx, env: &[(&str, &str)]) -> Option<String> {
    let lang = (plugin.lang)();
    with_ctx(dir, env, |ctx| {
        if !lang.applies(ctx) {
            return None;
        }
        lang.render(ctx).unwrap().map(|out| out.text)
    })
}

/// Whether `plugin`'s segment applies in a directory holding `names`.
pub fn applies_with(plugin: &LangPlugin, names: &[&str]) -> bool {
    let dir = dir_ctx(&[(Path::new("/x"), names)]);
    let lang = (plugin.lang)();
    with_ctx(&dir, &[], |ctx| lang.applies(ctx))
}
