//! `wsl` prompt segment: the WSL distribution, and a note when the working
//! directory is on a Windows disk (`/mnt/c`), where git and completion run
//! slower than on the Linux disk.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Wsl;

const LINUX_ICON: &str = "\u{f31a}";
const WINDOWS_ICON: &str = "\u{e70f}";
const QUIET: u8 = 66;
const WARNING: u8 = 178;

/// The drive letter when `dir` is on a Windows disk: `/mnt/c/x` is `C`.
pub fn windows_drive(dir: &Path) -> Option<char> {
    let rest = dir.to_str()?.strip_prefix("/mnt/")?;
    let mut parts = rest.splitn(2, '/');
    let drive = parts.next()?;
    let mut letters = drive.chars();
    let letter = letters.next().filter(char::is_ascii_alphabetic)?;
    letters
        .next()
        .is_none()
        .then(|| letter.to_ascii_uppercase())
}

/// The segment's text and color for `distro` in `dir`.
pub fn describe(distro: &str, dir: Option<&Path>) -> SegmentOut {
    match dir.and_then(windows_drive) {
        Some(drive) => {
            SegmentOut::new(format!("{distro} on {drive}: (slower)"), WARNING).icon(WINDOWS_ICON)
        }
        None => SegmentOut::new(distro, QUIET).icon(LINUX_ICON),
    }
}

impl Segment for Wsl {
    fn name(&self) -> &'static str {
        "wsl"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        hzksh_seg_common::env(ctx, "WSL_DISTRO_NAME").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(distro) = hzksh_seg_common::env(ctx, "WSL_DISTRO_NAME") else {
            return Ok(None);
        };
        Ok(Some(describe(&distro, ctx.dir.cwd())))
    }
}

hzksh_seg_common::segment_plugin!("wsl", Wsl);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_disks_are_noted() {
        assert_eq!(windows_drive(Path::new("/mnt/c/Users/me")), Some('C'));
        assert_eq!(windows_drive(Path::new("/mnt/d")), Some('D'));
        assert_eq!(windows_drive(Path::new("/mnt/wsl/x")), None);
        assert_eq!(windows_drive(Path::new("/home/me")), None);
        let home = describe("Ubuntu", Some(Path::new("/home/me")));
        assert_eq!((home.text.as_str(), home.color), ("Ubuntu", QUIET));
        let windows = describe("Ubuntu", Some(Path::new("/mnt/c/src")));
        assert_eq!(
            (windows.text.as_str(), windows.color),
            ("Ubuntu on C: (slower)", WARNING)
        );
    }
}
