//! `os_icon` prompt segment: a Nerd Font logo of the Linux distribution (from
//! `ID` in `/etc/os-release`), or of the OS.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct OsIcon;

/// Logo of a distribution `ID` (`ubuntu`, `arch`...); Tux when unknown.
pub fn icon(id: &str) -> &'static str {
    match id {
        "ubuntu" => "\u{f31b}",
        "debian" => "\u{f306}",
        "arch" | "archarm" => "\u{f303}",
        "endeavouros" => "\u{f322}",
        "manjaro" => "\u{f312}",
        "fedora" => "\u{f30a}",
        "rhel" | "redhat" => "\u{f316}",
        "centos" => "\u{f304}",
        "rocky" => "\u{f32b}",
        "almalinux" => "\u{f31d}",
        "opensuse" | "opensuse-tumbleweed" | "opensuse-leap" | "sles" => "\u{f314}",
        "linuxmint" => "\u{f30e}",
        "pop" => "\u{f32a}",
        "elementary" => "\u{f309}",
        "gentoo" => "\u{f30d}",
        "void" => "\u{f32e}",
        "nixos" => "\u{f313}",
        "alpine" => "\u{f300}",
        "kali" => "\u{f327}",
        "raspbian" => "\u{f315}",
        "freebsd" => "\u{f30c}",
        "macos" => "\u{f179}",
        _ => "\u{f31a}",
    }
}

/// `ID=...` of an os-release file.
pub fn os_id(os_release: &str) -> Option<String> {
    os_release.lines().find_map(|line| {
        let value = line.strip_prefix("ID=")?.trim().trim_matches('"');
        Some(value.to_owned())
    })
}

impl Segment for OsIcon {
    fn name(&self) -> &'static str {
        "os_icon"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let id = match std::env::consts::OS {
            "linux" => std::fs::read_to_string("/etc/os-release")
                .ok()
                .and_then(|text| os_id(&text))
                .unwrap_or_default(),
            other => other.to_owned(),
        };
        Ok(Some(SegmentOut::new(icon(&id), 255)))
    }
}

hzksh_seg_common::segment_plugin!("os_icon", OsIcon);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribution_logos() {
        let text = "NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n";
        assert_eq!(os_id(text).as_deref(), Some("ubuntu"));
        assert_eq!(os_id("ID=\"arch\"\n").as_deref(), Some("arch"));
        assert_eq!(icon("ubuntu"), "\u{f31b}");
        assert_eq!(icon("unknown-distro"), "\u{f31a}");
    }
}
