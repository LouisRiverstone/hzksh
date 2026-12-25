//! Prompt segments: what they get to render and what they return.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::PluginError;

/// Which line half a segment prefers when the user did not place it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Next to the directory, on the first line.
    Left,
    /// Right-aligned.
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
    /// The working directory.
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

    /// Whether the cwd holds an entry called `name`.
    pub fn has_in_cwd(&self, name: &str) -> bool {
        self.levels
            .first()
            .is_some_and(|(_, entries)| entries.contains(std::ffi::OsStr::new(name)))
    }

    /// Whether the cwd holds a file ending in `.ext`.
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
    /// The cached value for `key` while `binary` is unchanged, else runs
    /// `compute` and stores its result.
    fn get_or_compute(
        &self,
        key: &str,
        binary: &Path,
        compute: &dyn Fn() -> Option<String>,
    ) -> Option<String>;
}

/// Everything a segment may need to render.
pub struct PromptCtx<'a> {
    /// The cwd and its parents, already listed.
    pub dir: &'a DirCtx,
    /// The shell's variables (exported or not).
    pub env: &'a dyn Fn(&str) -> Option<String>,
    /// Exit status of the last command.
    pub last_status: i32,
    /// How long the last command ran, if one ran.
    pub last_duration: Option<Duration>,
    /// Number of background jobs.
    pub jobs: usize,
    /// Cache for slow version lookups.
    pub versions: &'a dyn VersionCache,
}

/// What a segment draws: an optional icon and colored text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SegmentOut {
    /// Glyph drawn before the text (dropped when the user's `icons` mode
    /// cannot show it).
    pub icon: Option<String>,
    /// The text.
    pub text: String,
    /// ANSI 256 color.
    pub color: u8,
    /// Drawn bold.
    pub bold: bool,
    /// Where a click on it goes, in terminals that make links clickable.
    pub link: Option<String>,
    /// Drawn muted after the text: what the segment does not know.
    pub muted: Option<&'static str>,
}

impl SegmentOut {
    /// `text` in ANSI 256 `color`, no icon.
    pub fn new(text: impl Into<String>, color: u8) -> Self {
        Self {
            icon: None,
            text: text.into(),
            color,
            bold: false,
            link: None,
            muted: None,
        }
    }

    /// Adds `mark` after the text, in the muted color.
    pub fn muted(mut self, mark: &'static str) -> Self {
        self.muted = Some(mark);
        self
    }

    /// Makes it a link to `url` (the repository page of a branch).
    pub fn link(mut self, url: impl Into<String>) -> Self {
        self.link = Some(url.into());
        self
    }

    /// Adds an icon, usually a Nerd Font glyph.
    pub fn icon(mut self, icon: &str) -> Self {
        self.icon = Some(icon.to_owned());
        self
    }
}

/// One piece of the prompt. Segments render in parallel threads under a
/// time budget; one that is late keeps its last value, dimmed.
pub trait Segment: Send + Sync {
    /// Name used in `config.toml` (`left = ["dir", "git"]`).
    fn name(&self) -> &'static str;
    /// The side it belongs to.
    fn side(&self) -> Side;
    /// Cheap check: no IO allowed, only the prebuilt [`DirCtx`] and env.
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool;
    /// `Ok(None)` hides the segment.
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError>;
    /// Commands that make the segment visible while one of them is being
    /// typed. Empty: always visible.
    fn show_on_command(&self) -> &'static [&'static str] {
        &[]
    }
}
