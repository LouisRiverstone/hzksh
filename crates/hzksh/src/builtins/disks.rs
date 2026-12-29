//! `disks [--json]`: the mounted disks (no memory or kernel file systems) with a
//! bar of their use in the theme's colors, a warning past 90%; under WSL
//! also the space left on the Windows disk that holds `ext4.vhdx`. The
//! mounts come from `/proc/self/mounts` (see [`crate::sysread`]); nothing
//! runs, not even on Windows.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::{Mount, Root, Space};
use crate::theme::Theme;

const USAGE: &str = "usage: disks [--json]";

/// How wide the bar is.
const BAR: usize = 20;

/// Past this share a disk is painted as an error and warned about.
const FULL: u64 = 90;
/// Deleted files held open are named past this much space.
const DELETED_NOTE: u64 = 100 * 1024 * 1024;

/// One disk and its space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Disk {
    pub mount: Mount,
    pub space: Space,
}

/// The Windows drive under WSL that holds the distribution's disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDrive {
    /// `C:`.
    pub letter: String,
    pub space: Space,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Disks {
    pub disks: Vec<Disk>,
    pub windows: Option<WindowsDrive>,
    /// Bytes of deleted files processes still hold open.
    pub deleted: u64,
}

/// The drive the Windows user's folder is on (`/mnt/c/Users/me` → `c`),
/// where WSL keeps `ext4.vhdx` unless it was moved; `c` when unknown.
pub fn vhdx_drive(windows_home: Option<&Path>) -> String {
    windows_home
        .and_then(|home| home.to_str())
        .and_then(|home| home.strip_prefix("/mnt/"))
        .and_then(|rest| rest.chars().next())
        .filter(char::is_ascii_alphabetic)
        .map_or_else(
            || "c".to_owned(),
            |letter| letter.to_ascii_lowercase().to_string(),
        )
}

/// The disks of `root`, measured by `space`; with `drive` (under WSL) the
/// Windows drive too.
pub fn gather(root: &Root, space: &dyn Fn(&Path) -> Option<Space>, drive: Option<&str>) -> Disks {
    let disks = root
        .disks()
        .into_iter()
        .filter_map(|mount| {
            let space = space(&mount.point)?;
            (space.total > 0).then_some(Disk { mount, space })
        })
        .collect();
    let windows = drive.and_then(|letter| {
        let space = space(&PathBuf::from(format!("/mnt/{letter}")))?;
        Some(WindowsDrive {
            letter: format!("{}:", letter.to_ascii_uppercase()),
            space,
        })
    });
    let deleted = crate::sysread::deleted_bytes(&root.deleted_open());
    Disks {
        disks,
        windows,
        deleted,
    }
}

/// `████████░░░░` filled to `percent`, `#` and `-` in ASCII.
pub(super) fn bar(percent: u64, ascii: bool) -> (String, String) {
    let filled = ((percent.min(100) as usize * BAR) + 50) / 100;
    let (full, empty) = match ascii {
        true => ("#", "-"),
        false => ("█", "░"),
    };
    (full.repeat(filled), empty.repeat(BAR - filled))
}

/// `69.9 GB of 955.6 GB (8%)`, as `sysinfo` says it.
fn share(space: Space) -> String {
    let used = super::sizes::size_label(space.used);
    let total = super::sizes::size_label(space.used + space.available);
    let percent = space.percent();
    tr(&format!("{used} of {total} ({percent}%)")).into_owned()
}

pub fn render(disks: &Disks, painted: bool, ascii: bool, theme: &Theme) -> String {
    let paint = |sgr: String, text: &str| match painted && !text.is_empty() {
        true => format!("\x1b[{sgr}m{text}\x1b[0m"),
        false => text.to_owned(),
    };
    let points: Vec<String> = disks
        .disks
        .iter()
        .map(|disk| disk.mount.point.display().to_string())
        .collect();
    let width = points
        .iter()
        .map(|point| unicode_width::UnicodeWidthStr::width(point.as_str()))
        .max()
        .unwrap_or(0);
    let kinds = disks
        .disks
        .iter()
        .map(|disk| disk.mount.kind.len())
        .max()
        .unwrap_or(0);
    let mut out = String::new();
    let mut warnings = Vec::new();
    for (disk, point) in disks.disks.iter().zip(&points) {
        let percent = disk.space.percent();
        let full = percent >= FULL;
        let color = match full {
            true => theme.error.sgr(),
            false => theme.accent.sgr(),
        };
        let (used, free) = bar(percent, ascii);
        let pad = " ".repeat(width - unicode_width::UnicodeWidthStr::width(point.as_str()));
        let share = share(disk.space);
        let share = match full {
            true => paint(theme.error.sgr(), &share),
            false => share,
        };
        out.push_str(&format!(
            "{}{pad}  {:<kinds$}  {}{}  {share}  {}\n",
            paint("1".to_owned(), point),
            disk.mount.kind,
            paint(color, &used),
            paint(theme.muted.sgr(), &free),
            paint(theme.muted.sgr(), &disk.mount.device),
        ));
        if full {
            let free = super::sizes::size_label(disk.space.available);
            warnings.push(tr(&format!("{point} is {percent}% full: {free} left")).into_owned());
        }
    }
    if let Some(drive) = &disks.windows {
        let free = super::sizes::size_label(drive.space.available);
        let total = super::sizes::size_label(drive.space.used + drive.space.available);
        let letter = &drive.letter;
        out.push('\n');
        out.push_str(&tr(&format!(
            "Windows {letter}, where ext4.vhdx lives: {free} free of {total}"
        )));
        out.push('\n');
        // The virtual disk grows into the Windows drive as files are
        // written here: past its free space, writes fail in both. Said
        // only once that drive is nearly full: a new disk may grow to 1 TB,
        // more than most drives have free.
        let root = disks
            .disks
            .iter()
            .find(|disk| disk.mount.point == Path::new("/"));
        if let Some(root) = root
            && root.space.available > drive.space.available
            && drive.space.percent() >= FULL
        {
            let room = super::sizes::size_label(root.space.available);
            warnings.push(
                tr(&format!(
                    "the WSL disk has room for {room} more, but {letter} has only {free}: free space on Windows (hzksh doctor says how to make the virtual disk give back what it frees)"
                ))
                .into_owned(),
            );
        }
    }
    if disks.deleted >= DELETED_NOTE {
        let held = super::sizes::size_label(disks.deleted);
        out.push('\n');
        out.push_str(&tr(&format!(
            "{held} is held by deleted files still open: `whouses --deleted` names the processes"
        )));
        out.push('\n');
    }
    if !warnings.is_empty() {
        out.push('\n');
    }
    for warning in warnings {
        let mark = crate::theme::icon_prefix(hzksh_api::icons::MSG_WARN);
        out.push_str(&paint(theme.error.sgr(), &format!("{mark}{warning}")));
        out.push('\n');
    }
    out
}

/// The disks as one JSON object, sizes in bytes; `windows` is null
/// outside WSL.
pub fn json(disks: &Disks) -> String {
    let space = |space: Space| {
        serde_json::json!({
            "total": space.total,
            "used": space.used,
            "available": space.available,
            "percent": space.percent(),
        })
    };
    let list: Vec<serde_json::Value> = disks
        .disks
        .iter()
        .map(|disk| {
            let mut value = space(disk.space);
            value["device"] = disk.mount.device.clone().into();
            value["mount"] = disk.mount.point.display().to_string().into();
            value["type"] = disk.mount.kind.clone().into();
            value
        })
        .collect();
    let windows = disks.windows.as_ref().map(|drive| {
        let mut value = space(drive.space);
        value["drive"] = drive.letter.clone().into();
        value
    });
    let value = serde_json::json!({ "disks": list, "windows": windows });
    format!("{value:#}\n")
}

pub fn disks(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let as_json = match &args[1..] {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err(ShellError::new("BUILTIN_USAGE", USAGE)),
    };
    let drive = crate::wsl::distro(&|name| shell.var(name)).map(|_| {
        let data = hzksh_api::paths::data_home(&|name| shell.var(name));
        vhdx_drive(crate::wsl::kept_windows_home(data.as_deref()).as_deref())
    });
    let found = gather(&Root::real(), &crate::sysread::space, drive.as_deref());
    let painted = io.tty() && crate::error::no_color_unset();
    let ascii = crate::theme::current_icons().mode == crate::theme::IconMode::Ascii;
    let out = match as_json {
        true => json(&found),
        false => render(&found, painted, ascii, &crate::theme::current_theme()),
    };
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sysread::fake;

    const MOUNTS: &str = "none /usr/lib/modules/6.6 overlay rw 0 0\n\
        none /mnt/wsl tmpfs rw 0 0\n\
        drivers /usr/lib/wsl/drivers 9p ro 0 0\n\
        /dev/sdd / ext4 rw 0 0\n\
        none /mnt/wslg tmpfs rw 0 0\n\
        /dev/sdd /mnt/wslg/distro ext4 ro 0 0\n\
        proc /proc proc rw 0 0\n\
        C:\\134 /mnt/c 9p rw 0 0\n\
        /dev/sde /media/my\\040disk ext4 rw 0 0\n\
        /dev/sdd /home/me/bind ext4 rw 0 0\n\
        tmpfs /tmp tmpfs rw 0 0\n";

    fn gb(n: u64) -> u64 {
        n * 1024 * 1024 * 1024
    }

    fn sizes(path: &Path) -> Option<Space> {
        let (used, available) = match path.to_str()? {
            "/" => (gb(70), gb(885)),
            "/mnt/c" => (gb(460), gb(16)),
            "/media/my disk" => (gb(95), gb(5)),
            _ => return None,
        };
        Some(Space {
            total: used + available,
            used,
            available,
        })
    }

    #[test]
    fn only_real_disks_are_listed() {
        let (root, dir) = fake("disks", &[("/proc/self/mounts", MOUNTS)]);
        let points: Vec<PathBuf> = root.disks().into_iter().map(|mount| mount.point).collect();
        assert_eq!(
            points,
            [
                PathBuf::from("/"),
                PathBuf::from("/mnt/c"),
                PathBuf::from("/media/my disk")
            ]
        );
        assert_eq!(root.disks()[1].device, "C:\\");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_disks_as_json() {
        let (root, dir) = fake("disks-json", &[("/proc/self/mounts", MOUNTS)]);
        let found = gather(&root, &sizes, Some("c"));
        let value: serde_json::Value = serde_json::from_str(&json(&found)).unwrap();
        assert_eq!(value["disks"][0]["mount"], "/");
        assert_eq!(value["disks"][0]["device"], "/dev/sdd");
        assert_eq!(value["disks"][0]["type"], "ext4");
        assert_eq!(value["disks"][2]["mount"], "/media/my disk");
        assert_eq!(value["disks"][2]["percent"], 95);
        assert_eq!(value["disks"][2]["available"], gb(5));
        assert_eq!(value["windows"]["drive"], "C:");
        assert_eq!(value["windows"]["used"], gb(460));
        let native = gather(&root, &sizes, None);
        let value: serde_json::Value = serde_json::from_str(&json(&native)).unwrap();
        assert!(value["windows"].is_null());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bars_warnings_and_the_windows_drive() {
        let (root, dir) = fake("disks-card", &[("/proc/self/mounts", MOUNTS)]);
        let found = gather(&root, &sizes, Some("c"));
        let text = render(&found, false, true, &Theme::DARK);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "/               ext4  ##------------------  70.0 GB of 955.0 GB (8%)  /dev/sdd"
        );
        assert_eq!(
            lines[2],
            "/media/my disk  ext4  ###################-  95.0 GB of 100.0 GB (95%)  /dev/sde"
        );
        assert_eq!(
            lines[4],
            "Windows C:, where ext4.vhdx lives: 16.0 GB free of 476.0 GB"
        );
        assert!(
            text.contains("/media/my disk is 95% full: 5.0 GB left\n"),
            "{text}"
        );
        assert!(
            text.contains("the WSL disk has room for 885.0 GB more, but C: has only 16.0 GB"),
            "{text}"
        );
        let painted = render(&found, true, false, &Theme::DARK);
        assert!(painted.contains(&format!(
            "\x1b[{}m███████████████████",
            Theme::DARK.error.sgr()
        )));
        // Outside WSL there is no Windows line.
        let native = gather(&root, &sizes, None);
        let roomy = |path: &Path| match path.to_str()? {
            "/mnt/c" => Some(Space {
                total: gb(476),
                used: gb(160),
                available: gb(316),
            }),
            _ => sizes(path),
        };
        let roomy = render(&gather(&root, &roomy, Some("c")), false, true, &Theme::DARK);
        assert!(!roomy.contains("room for"), "{roomy}");
        assert!(!render(&native, false, true, &Theme::DARK).contains("Windows"));
        assert!(!text.contains("deleted"), "{text}");
        let held = Disks {
            deleted: gb(2),
            ..native
        };
        assert!(render(&held, false, true, &Theme::DARK).contains(
            "2.0 GB is held by deleted files still open: `whouses --deleted` names the processes"
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_virtual_disk_is_on_the_drive_of_the_windows_user() {
        assert_eq!(vhdx_drive(Some(Path::new("/mnt/d/Users/me"))), "d");
        assert_eq!(vhdx_drive(None), "c");
        assert_eq!(vhdx_drive(Some(Path::new("/home/me"))), "c");
    }
}
