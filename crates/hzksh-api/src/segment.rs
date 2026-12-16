use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::PluginError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// Directory listing of the cwd and its parents, built once per `chpwd` by the
/// core so segments never touch the filesystem to decide whether they apply.
#[derive(Debug, Clone, Default)]
pub struct DirCtx {
    /// `levels[0]` is the cwd, then each parent up to (and including) `$HOME`
    /// or `/`.
    pub levels: Vec<(PathBuf, HashSet<OsString>)>,
}

impl DirCtx {
    pub fn cwd(&self) -> Option<&Path> {
        self.levels.first().map(|(path, _)| path.as_path())
    }

    /// Nearest directory (cwd or a parent) containing `name`.
    pub fn find_up(&self, name: &str) -> Option<&Path> {
        self.levels
            .iter()
            .find(|(_, entries)| entries.contains(std::ffi::OsStr::new(name)))
            .map(|(path, _)| path.as_path())
    }

    pub fn has_in_cwd(&self, name: &str) -> bool {
        self.levels
            .first()
            .is_some_and(|(_, entries)| entries.contains(std::ffi::OsStr::new(name)))
    }

    pub fn has_ext_in_cwd(&self, ext: &str) -> bool {
        let Some((_, entries)) = self.levels.first() else {
            return false;
        };
        entries
            .iter()
            .any(|entry| Path::new(entry).extension().is_some_and(|e| e == ext))
    }
}

/// Memoizes slow lookups (e.g. `php -v`) keyed by a binary path and its mtime.
pub trait VersionCache: Send + Sync {
    fn get_or_compute(
        &self,
        key: &str,
        binary: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String>;
}

/// Everything a segment may need to render.
pub struct PromptCtx<'a> {
    pub dir: &'a DirCtx,
    pub env: &'a dyn Fn(&str) -> Option<String>,
    pub last_status: i32,
    pub last_duration: Option<Duration>,
    pub jobs: usize,
    pub versions: &'a dyn VersionCache,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentOut {
    pub icon: Option<String>,
    pub text: String,
    /// ANSI 256 color.
    pub color: u8,
    pub bold: bool,
}

impl SegmentOut {
    pub fn new(text: impl Into<String>, color: u8) -> Self {
        Self {
            icon: None,
            text: text.into(),
            color,
            bold: false,
        }
    }

    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_owned());
        self
    }
}

pub trait Segment: Send + Sync {
    /// Name used in `config.toml` (`left = ["dir", "git"]`).
    fn name(&self) -> &'static str;
    fn side(&self) -> Side;
    /// Cheap check: no IO allowed, only the prebuilt [`DirCtx`] and env.
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool;
    /// `Ok(None)` hides the segment.
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError>;
    /// Commands that make the segment visible while one of them is being
    /// typed (powerlevel10k's `SHOW_ON_COMMAND`). Empty: always visible.
    fn show_on_command(&self) -> &'static [&'static str] {
        &[]
    }
}
