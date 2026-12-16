//! Test helpers for the segment crates. Not part of the plugin API.
#![doc(hidden)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use hzksh_api::{DirCtx, PromptCtx, Segment, VersionCache};

/// Computes every time.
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

/// What `segment` shows with these environment variables, in a directory
/// with no files; `None` when it does not apply.
pub fn render(segment: &dyn Segment, vars: &[(&str, &str)]) -> Option<String> {
    render_in(segment, &DirCtx::default(), vars)
}

/// Like [`render`], in `dir`.
pub fn render_in(segment: &dyn Segment, dir: &DirCtx, vars: &[(&str, &str)]) -> Option<String> {
    let vars: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    let env = move |name: &str| vars.get(name).cloned();
    let ctx = PromptCtx {
        dir,
        env: &env,
        last_status: 0,
        last_duration: None,
        jobs: 0,
        versions: &NoCache,
    };
    if !segment.applies(&ctx) {
        return None;
    }
    segment.render(&ctx).unwrap().map(|out| out.text)
}

/// A fresh directory under the system temp dir, unique per process.
pub fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-seg-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
