//! `hzksh doctor`: checks what makes the shell look or start wrong (font,
//! colors, login shell, config, slow plugins) and says what to do for each.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use hzksh_api::Plugin;

use super::default_shell::{listed, login_shell};
use crate::ShellError;
use crate::config::{Config, config_dir};
use crate::shell::{Shell, Vars};
use crate::theme::IconMode;

/// `hzksh doctor --script FILE`: the lines that run differently under sh
/// rules (where the file goes when its first line names sh or bash).
fn script_report(file: &Path) -> Result<(), ShellError> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| ShellError::new("USAGE", format!("{}: {error}", file.display())))?;
    print!("{}", super::script::lint_report(file, &text).0);
    Ok(())
}

/// `~/.hzkshrc` read by `lint` and `fmt`: whether it parses, and whether
/// it is indented the way `fmt` writes it.
fn rc_check(vars: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    let Some(rc) = vars("HOME").map(|home| PathBuf::from(home).join(".hzkshrc")) else {
        return Vec::new();
    };
    let Ok(text) = std::fs::read_to_string(&rc) else {
        return Vec::new();
    };
    let shown = "~/.hzkshrc";
    if let Err(error) = crate::parse::parse(&text, &|_: &str| None) {
        return vec![Check::new(
            Level::Fail,
            format!("{shown}: {}", error.message),
            format!("hzksh lint {shown}"),
        )];
    }
    let mut checks = Vec::new();
    let notes = crate::posix_check::check(&text).map_or(0, |found| found.len());
    let title = match notes {
        0 => format!("{shown} parses, and runs the same under sh rules"),
        n => format!("{shown} parses; {n} line(s) would run differently under sh rules"),
    };
    let fix = match notes {
        0 => String::new(),
        _ => format!("only if you source it from bash: hzksh lint {shown}"),
    };
    checks.push(Check::new(Level::Ok, title, fix));
    if crate::fmt::format(&text).is_ok_and(|formatted| formatted != text) {
        checks.push(Check::new(
            Level::Warn,
            format!("{shown} is not indented the way `hzksh fmt` writes it"),
            format!("hzksh fmt -w {shown}"),
        ));
    }
    checks
}

/// A plugin slower than this to load is reported.
const SLOW_PLUGIN: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

struct Check {
    level: Level,
    title: String,
    /// What to do about it; empty when nothing.
    fix: String,
}

impl Check {
    fn new(level: Level, title: impl Into<String>, fix: impl Into<String>) -> Check {
        Check {
            level,
            title: title.into(),
            fix: fix.into(),
        }
    }
}

/// Internal errors of the last week, from their reports.
/// The disk with the home folder nearly full; under WSL the WSL part says
/// it, with the virtual disk beside it.
fn space_check(vars: &dyn Fn(&str) -> Option<String>) -> Option<Check> {
    if crate::wsl::distro(vars).is_some() {
        return None;
    }
    let stat = nix::sys::statvfs::statvfs(vars("HOME")?.as_str()).ok()?;
    let block = stat.fragment_size();
    let total = stat.blocks() * block;
    let free = stat.blocks_available() * block;
    let used = total.saturating_sub(stat.blocks_free() * block);
    let full = total > 0 && used * 10 > total * 9;
    full.then(|| {
        Check::new(
            Level::Warn,
            format!(
                "the disk with your home folder is {}% full ({} free)",
                used * 100 / total,
                crate::procs::human_bytes(free)
            ),
            "`hzksh clean` lists what takes the space, biggest first, and frees what you mark",
        )
    })
}

fn crash_check(vars: &dyn Fn(&str) -> Option<String>) -> Option<Check> {
    let dir = crate::crash::dir(vars)?;
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    let recent: Vec<_> = crate::crash::recent(&dir)
        .into_iter()
        .filter(|(file, _)| {
            file.metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.elapsed().ok())
                .is_some_and(|age| age < week)
        })
        .collect();
    let (latest, message) = recent.first()?;
    let count = match recent.len() {
        1 => "1 internal error".to_owned(),
        n => format!("{n} internal errors"),
    };
    let home = vars("HOME").map(std::path::PathBuf::from);
    Some(Check::new(
        Level::Warn,
        format!("{count} in the last week; the latest: {message}"),
        format!(
            "report in {}\n`hzksh bug-report` writes the text of an issue with it",
            crate::config_check::tilde(latest, home.as_deref())
        ),
    ))
}

fn config_check(file: Option<&Path>) -> Check {
    let Some(file) = file else {
        return Check::new(Level::Warn, "no config directory: HOME is not set", "");
    };
    if !file.exists() {
        return Check::new(
            Level::Ok,
            format!("{}: not created yet, defaults in use", file.display()),
            "",
        );
    }
    match Config::load(file) {
        (_, None) => Check::new(Level::Ok, format!("{} is valid", file.display()), ""),
        (_, Some(error)) => Check::new(
            Level::Fail,
            error.message,
            "fix the line it names; until then the defaults are used",
        ),
    }
}

/// Font families with "Nerd" in their name, from fontconfig.
/// The language messages are shown in, and how much of it is translated.
fn language_check() -> Check {
    let Some(catalog) = crate::i18n::current() else {
        return Check::new(Level::Ok, "language: English", "");
    };
    let total = crate::i18n::english_count().max(1);
    let percent = catalog.mapped * 100 / total;
    Check::new(
        Level::Ok,
        format!(
            "language: {}, {percent}% of the messages translated",
            catalog.name
        ),
        "",
    )
}

/// Files and `PATH` entries another user could use to run commands as you.
fn safety_checks(shell: &Shell, vars: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    let rc = vars("HOME").map(|home| PathBuf::from(home).join(".hzkshrc"));
    let risks = crate::safety::risks(shell, rc.as_deref());
    if risks.is_empty() {
        let title = "startup files are yours alone, PATH has no shared directories";
        return vec![Check::new(Level::Ok, title, "")];
    }
    risks
        .into_iter()
        .map(|risk| {
            Check::new(
                Level::Warn,
                format!("{}: {}", risk.place, risk.why),
                risk.fix,
            )
        })
        .collect()
}

/// Under WSL: Windows commands that come before a Linux one of their name.
fn wsl_checks(vars: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    if !crate::wsl_path::active() {
        return Vec::new();
    }
    let path = vars("PATH").unwrap_or_default();
    let Some(listing) = crate::wsl_path::rescan(&path) else {
        return Vec::new();
    };
    let linux_has =
        |dir: &str, name: &str| crate::exec::path_hash::is_executable(&Path::new(dir).join(name));
    let found = crate::wsl_path::shadowed(&path, &listing, &linux_has);
    let mut checks = Vec::new();
    if found.is_empty() {
        checks.push(Check::new(
            Level::Ok,
            "no Windows command hides a Linux one in PATH",
            "",
        ));
        return checks;
    }
    checks.extend(found.into_iter().take(10)
        .map(|(name, windows, linux)| {
            Check::new(
                Level::Warn,
                format!("`{name}` runs {windows}, which comes before {linux} in PATH"),
                "put the Linux folders first in PATH, or set appendWindowsPath = false under [interop] in /etc/wsl.conf",
            )
        }));
    checks
}

/// Under WSL: its version, systemd, interop, `appendWindowsPath`, a
/// project on the Windows disk, the memory limit and the clock.
fn wsl_health(vars: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    if vars("WSL_DISTRO_NAME").is_none_or(|name| name.is_empty()) {
        return Vec::new();
    }
    let mut checks = Vec::new();
    let version = std::fs::read_to_string("/proc/version").unwrap_or_default();
    let two = version.contains("WSL2");
    checks.push(Check::new(
        Level::Ok,
        if two { "WSL 2" } else { "WSL 1" },
        "",
    ));
    let conf = std::fs::read_to_string("/etc/wsl.conf").unwrap_or_default();
    let systemd =
        std::fs::read_to_string("/proc/1/comm").is_ok_and(|name| name.trim() == "systemd");
    checks.push(match systemd {
        true => Check::new(Level::Ok, "systemd runs", ""),
        false => Check::new(
            Level::Warn,
            "systemd is off: services such as docker do not start by themselves",
            "add `systemd=true` under [boot] in /etc/wsl.conf, then run `wsl.exe --shutdown` and open the terminal again",
        ),
    });
    let interop = ["WSLInterop", "WSLInterop-late"]
        .iter()
        .any(|name| Path::new("/proc/sys/fs/binfmt_misc").join(name).exists());
    checks.push(match interop {
        true => Check::new(Level::Ok, "Windows programs run from Linux (interop)", ""),
        false => Check::new(
            Level::Warn,
            "interop is off: Windows programs (explorer.exe, clip.exe, code) cannot run from here",
            "set `enabled=true` under [interop] in /etc/wsl.conf, then run `wsl.exe --shutdown`",
        ),
    });
    let appended = crate::wsl::ini_value(&conf, "interop", "appendWindowsPath")
        .is_none_or(|value| !value.eq_ignore_ascii_case("false"));
    checks.push(Check::new(
        Level::Ok,
        match appended {
            true => "Windows folders are added to PATH (appendWindowsPath)",
            false => "Windows folders are not added to PATH (appendWindowsPath = false)",
        },
        "",
    ));
    let cwd = std::env::current_dir().unwrap_or_default();
    let on_windows_disk = cwd
        .to_str()
        .and_then(|dir| dir.strip_prefix("/mnt/"))
        .is_some_and(|rest| {
            rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && rest.chars().nth(1).is_none_or(|c| c == '/')
        });
    if on_windows_disk && cwd.join(".git").exists() {
        checks.push(Check::new(
            Level::Warn,
            format!("{} is on the Windows disk: git and builds run many times slower there", cwd.display()),
            "keep projects under ~ (move it with `mv`); Windows still opens them at \\\\wsl.localhost\\<distro>\\home\\...",
        ));
    }
    checks.extend(dev_tools(&cwd, on_windows_disk));
    checks.extend(disk_checks(
        vars("WSL_DISTRO_NAME").unwrap_or_default().as_str(),
    ));
    let data = hzksh_api::paths::data_home(vars);
    if two {
        let limit = crate::wsl::user_folder(data.as_deref())
            .and_then(|home| std::fs::read_to_string(home.join(".wslconfig")).ok())
            .and_then(|text| crate::wsl::ini_value(&text, "wsl2", "memory"));
        let total = std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|info| {
                info.lines().find_map(|line| {
                    line.strip_prefix("MemTotal:").map(|kb| {
                        kb.trim()
                            .trim_end_matches(" kB")
                            .trim()
                            .parse::<u64>()
                            .unwrap_or(0)
                    })
                })
            })
            .map(|kb| format!("{:.1} GB", kb as f64 / 1_048_576.0))
            .unwrap_or_default();
        checks.push(Check::new(
            Level::Ok,
            match limit {
                Some(limit) => format!("memory for WSL: {limit}, set in .wslconfig ({total} seen)"),
                None => {
                    format!("memory for WSL: {total}, Windows' default (no memory = in .wslconfig)")
                }
            },
            "",
        ));
    }
    if two {
        let mode = crate::wsl::kept_networking_mode(data.as_deref(), true);
        let host = crate::wsl::windows_host(data.as_deref()).unwrap_or_default();
        checks.push(Check::new(
            Level::Ok,
            format!("network: {mode}, Windows at {host}"),
            "",
        ));
    }
    checks.push(dns_check());
    // Asked again here, in case Windows' language changed.
    let _ = crate::wsl::kept_windows_language(data.as_deref(), true);
    if let Some((windows, zone)) = crate::wsl::windows_utc_offset() {
        let linux = jiff::Zoned::now().offset().seconds() / 60;
        let shown = |minutes: i64| {
            format!(
                "UTC{}{:02}:{:02}",
                if minutes < 0 { '-' } else { '+' },
                minutes.abs() / 60,
                minutes.abs() % 60
            )
        };
        checks.push(match i64::from(linux) == windows {
            true => Check::new(Level::Ok, format!("the time zone agrees with Windows ({})", shown(windows)), ""),
            false => Check::new(
                Level::Warn,
                format!("the Linux time zone ({}) is not Windows' ({zone}, {})", shown(i64::from(linux)), shown(windows)),
                "pick yours from `timedatectl list-timezones` and run `sudo timedatectl set-timezone Region/City`",
            ),
        });
    }
    if let Some(offset) = crate::wsl::clock_offset(data.as_deref()) {
        checks.push(match offset.abs() > 30 {
            false => Check::new(Level::Ok, "the clock agrees with Windows", ""),
            true => Check::new(
                Level::Warn,
                format!("the Linux clock is {}s off Windows' (usual after Windows sleeps): TLS, git and make fail", offset.abs()),
                "run `sudo hwclock -s`; if it does not help, `wsl.exe --shutdown` and open the terminal again",
            ),
        });
    }
    checks
}

/// How full the distribution's disk is, and how much more its virtual disk
/// takes on Windows: an ext4.vhdx grows as files are written and does not
/// shrink when they are deleted.
fn disk_checks(distro: &str) -> Vec<Check> {
    let mut checks = Vec::new();
    let Ok(stat) = nix::sys::statvfs::statvfs("/") else {
        return checks;
    };
    let block = stat.fragment_size();
    let total = stat.blocks() * block;
    let used = total.saturating_sub(stat.blocks_free() * block);
    let gb = |bytes: u64| format!("{:.1} GB", bytes as f64 / 1e9);
    if total > 0 && used * 10 > total * 9 {
        checks.push(Check::new(
            Level::Warn,
            format!(
                "the WSL disk is {}% full ({} of {})",
                used * 100 / total,
                gb(used),
                gb(total)
            ),
            "`hzksh clean` lists what takes the space, biggest first, and frees what you mark",
        ));
    }
    let Some(disk) = crate::wsl::distro_disk(distro) else {
        return checks;
    };
    let Ok(meta) = disk.metadata() else {
        return checks;
    };
    let size = std::os::unix::fs::MetadataExt::blocks(&meta) * 512;
    let slack = size.saturating_sub(used);
    if slack > 10_000_000_000 && slack * 4 > used {
        checks.push(Check::new(
            Level::Warn,
            format!("the virtual disk takes {} on Windows for {} used here: it does not shrink by itself", gb(size), gb(used)),
            format!("from PowerShell: `wsl.exe --shutdown`, then `wsl.exe --manage {distro} --set-sparse true` (from then on it gives freed space back to Windows)"),
        ));
    }
    if slack <= 10_000_000_000 || slack * 4 <= used {
        checks.push(Check::new(
            Level::Ok,
            format!("virtual disk: {} on Windows, {} used", gb(size), gb(used)),
            "",
        ));
    }
    checks
}

/// Docker Desktop, the Git Credential Manager and the Windows drives, as
/// development tools under WSL meet them.
fn dev_tools(cwd: &Path, on_windows_disk: bool) -> Vec<Check> {
    let mut checks = Vec::new();
    let desktop = Path::new("/mnt/c/Program Files/Docker/Docker/resources/bin/docker.exe").exists();
    let linked = Path::new("/mnt/wsl/docker-desktop").exists();
    if desktop && !linked {
        checks.push(Check::new(
            Level::Warn,
            "Docker Desktop is installed but not reachable from this distribution: `docker` only complains",
            "start Docker Desktop and turn this distribution on in Settings → Resources → WSL integration",
        ));
    }
    if desktop && linked {
        checks.push(Check::new(
            Level::Ok,
            "Docker Desktop reaches this distribution",
            "",
        ));
    }
    let git = |args: &[&str], dir: &Path| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let manager = "/mnt/c/Program Files/Git/mingw64/bin/git-credential-manager.exe";
    if Path::new(manager).exists()
        && git(&["config", "--global", "--get", "credential.helper"], cwd).is_none()
    {
        checks.push(Check::new(
            Level::Warn,
            "git asks for passwords here, while Windows has the Git Credential Manager",
            format!(
                "git config --global credential.helper \"{}\"",
                manager.replace(' ', "\\ ")
            ),
        ));
    }
    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    let without_metadata = mounts.lines().any(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        fields
            .get(1)
            .is_some_and(|point| crate::wsl::on_windows_drive(Path::new(point)))
            && fields
                .get(3)
                .is_some_and(|options| !options.split(',').any(|option| option == "metadata"))
    });
    if without_metadata {
        checks.push(Check::new(
            Level::Warn,
            "the Windows drives are mounted without `metadata`: chmod has no effect on /mnt/c",
            "add `options = \"metadata\"` under [automount] in /etc/wsl.conf, then `wsl.exe --shutdown`",
        ));
    }
    if on_windows_disk && cwd.join(".git").exists() {
        if without_metadata
            && git(&["config", "--get", "core.fileMode"], cwd).as_deref() != Some("false")
        {
            checks.push(Check::new(
                Level::Warn,
                "git sees every file of this repository change mode, because /mnt/c has no modes",
                "git config core.fileMode false",
            ));
        }
        if git(&["config", "--get", "core.autocrlf"], cwd).as_deref() == Some("true") {
            checks.push(Check::new(
                Level::Warn,
                "core.autocrlf is true here: Linux tools write \\n and git shows whole files as changed",
                "git config core.autocrlf input",
            ));
        }
    }
    checks
}

/// Whether names resolve, within a few seconds: a VPN on Windows often
/// leaves WSL's resolver pointing nowhere.
fn dns_check() -> Check {
    use std::net::ToSocketAddrs;
    let (send, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(
            ("github.com", 443)
                .to_socket_addrs()
                .map(|mut found| found.next().is_some()),
        );
    });
    let server = std::fs::read_to_string("/etc/resolv.conf")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("nameserver")
                    .map(|server| server.trim().to_owned())
            })
        })
        .unwrap_or_default();
    match answer.recv_timeout(std::time::Duration::from_secs(4)) {
        Ok(Ok(true)) => Check::new(Level::Ok, format!("names resolve (DNS {server})"), ""),
        _ => Check::new(
            Level::Warn,
            format!("names do not resolve through {server}: often a VPN on Windows"),
            "add `dnsTunneling=true` (or `networkingMode=mirrored`) under [wsl2] in %USERPROFILE%\\.wslconfig, then `wsl.exe --shutdown`",
        ),
    }
}

/// Windows Terminal draws with the fonts Windows has, not Linux's.
fn nerd_font_check() -> Check {
    match crate::wsl::nerd_fonts().into_iter().next() {
        Some(family) => Check::new(Level::Ok, format!("Nerd Font on Windows: {family}"), ""),
        None => Check::new(
            Level::Warn,
            "no Nerd Font installed on Windows, where Windows Terminal looks for fonts: icons show as boxes",
            "download one from nerdfonts.com, open its .ttf files in Windows and press Install, then run `hzksh wsl profile`",
        ),
    }
}

fn nerd_fonts() -> Option<Vec<String>> {
    let output = Command::new("fc-list")
        .args([":", "family"])
        .output()
        .ok()?;
    let mut families: Vec<String> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("Nerd"))
        .map(|line| line.split(',').next().unwrap_or(line).trim().to_owned())
        .collect();
    families.sort();
    families.dedup();
    Some(families)
}

fn font_check(icons: IconMode) -> Check {
    if icons != IconMode::Nerd {
        return Check::new(
            Level::Ok,
            "icons are off ([prompt] icons is not \"nerd\")",
            "",
        );
    }
    // Under WSL the terminal is a Windows program: Windows' fonts count.
    if crate::wsl_path::active() {
        return nerd_font_check();
    }
    let sample = "\u{e0a0} \u{f07b} \u{e7a8} \u{e718} \u{f308}";
    let fix = format!(
        "these should be a branch, a folder, Rust, Node and Docker: {sample}\n\
         if they show as boxes, install a Nerd Font in the terminal, or set icons = \"unicode\""
    );
    match nerd_fonts() {
        Some(fonts) if !fonts.is_empty() => {
            let shown = fonts.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            Check::new(Level::Ok, format!("Nerd Font installed: {shown}"), "")
        }
        // Over ssh the terminal's fonts live elsewhere.
        _ => Check::new(Level::Warn, "no Nerd Font found on this system", fix),
    }
}

/// Accents and icons need a UTF-8 locale; the first of these set decides.
fn locale_check(vars: &dyn Fn(&str) -> Option<String>) -> Check {
    let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .find_map(|name| vars(name).filter(|value| !value.is_empty()))
        .unwrap_or_else(|| "C".to_owned());
    let lower = locale.to_ascii_lowercase();
    if lower.contains("utf-8") || lower.contains("utf8") {
        return Check::new(Level::Ok, format!("the locale is UTF-8 ({locale})"), "");
    }
    Check::new(
        Level::Warn,
        format!("the locale is not UTF-8 ({locale}): accents and icons may show wrong"),
        "add `export LANG=C.UTF-8` to ~/.profile, and unset LC_ALL and LC_CTYPE if they differ",
    )
}

/// A start slower than this is reported.
const SLOW_START: Duration = Duration::from_millis(100);

/// The median of three runs of `hzksh -i -c exit`.
fn startup_check(binary: &Path) -> Option<Check> {
    let mut times = [Duration::ZERO; 3];
    for time in &mut times {
        let mut command = Command::new(binary);
        command
            .args(["-i", "-c", "exit"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let started = std::time::Instant::now();
        crate::procs::output_in_group(command, Duration::from_secs(5))?;
        *time = started.elapsed();
    }
    times.sort();
    Some(startup_verdict(times[1]))
}

fn startup_verdict(median: Duration) -> Check {
    let title = format!("startup takes {} ms", median.as_millis());
    match median > SLOW_START {
        true => Check::new(
            Level::Warn,
            title,
            "`hzksh profile` shows where the time goes",
        ),
        false => Check::new(Level::Ok, title, ""),
    }
}

fn color_check(vars: &dyn Fn(&str) -> Option<String>) -> Check {
    let colorterm = vars("COLORTERM").unwrap_or_default();
    let term = vars("TERM").unwrap_or_default();
    if vars("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return Check::new(
            Level::Warn,
            "NO_COLOR is set: output has no colors",
            "unset NO_COLOR to get them back",
        );
    }
    if matches!(colorterm.as_str(), "truecolor" | "24bit") {
        return Check::new(Level::Ok, "the terminal shows 24-bit color", "");
    }
    if term.contains("256color") {
        return Check::new(
            Level::Ok,
            format!("the terminal shows 256 colors ({term})"),
            "",
        );
    }
    Check::new(
        Level::Warn,
        format!("the terminal may show only 8 colors (TERM={term})"),
        "themes use the nearest color; a terminal with COLORTERM=truecolor shows them exactly",
    )
}

fn shell_checks(binary: Option<&Path>, vars: &dyn Fn(&str) -> Option<String>) -> Vec<Check> {
    let Some(binary) = binary else {
        return vec![Check::new(
            Level::Warn,
            "could not find the running binary",
            "",
        )];
    };
    let shells = std::fs::read_to_string("/etc/shells").unwrap_or_default();
    let path = binary.display();
    let mut checks = Vec::new();
    checks.push(match listed(&shells, binary) {
        true => Check::new(Level::Ok, format!("{path} is in /etc/shells"), ""),
        false => Check::new(
            Level::Warn,
            format!("{path} is not in /etc/shells, so chsh refuses it"),
            "run `hzksh set-default`",
        ),
    });
    checks.push(match login_shell() {
        Some(shell) if shell == binary => Check::new(Level::Ok, "hzksh is your login shell", ""),
        Some(shell) => Check::new(
            Level::Warn,
            format!("your login shell is {}", shell.display()),
            "run `hzksh set-default` to make it hzksh",
        ),
        None => Check::new(Level::Warn, "could not read your login shell", ""),
    });
    let env_shell = vars("SHELL").map(PathBuf::from);
    if login_shell().as_deref() == Some(binary) && env_shell.as_deref() != Some(binary) {
        checks.push(Check::new(
            Level::Warn,
            format!(
                "$SHELL is still {}",
                env_shell.map_or("unset".to_owned(), |p| p.display().to_string())
            ),
            "log out and back in: programs that open a shell read $SHELL",
        ));
    }
    checks
}

fn plugin_check(plugins: &[(&'static str, Duration)]) -> Check {
    let mut slow: Vec<&(&str, Duration)> = plugins
        .iter()
        .filter(|(_, time)| *time > SLOW_PLUGIN)
        .collect();
    if slow.is_empty() {
        return Check::new(
            Level::Ok,
            format!(
                "{} plugins, none slower than {} ms to load",
                plugins.len(),
                SLOW_PLUGIN.as_millis()
            ),
            "",
        );
    }
    slow.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
    let names: Vec<String> = slow
        .iter()
        .map(|(name, time)| format!("{name} ({:.1} ms)", time.as_secs_f64() * 1000.0))
        .collect();
    Check::new(
        Level::Warn,
        format!("slow to load: {}", names.join(", ")),
        "`hzksh profile` shows the details; turn off what you do not use in [plugins]",
    )
}

/// `hzksh doctor`
pub fn run(args: &[String], compiled: &[Box<dyn Plugin>]) -> Result<(), ShellError> {
    if let [flag, file] = args
        && flag == "--script"
    {
        return script_report(Path::new(file));
    }
    if let Some(extra) = args.first() {
        return Err(ShellError::new(
            "USAGE",
            format!("hzksh doctor: unknown argument {extra}"),
        ));
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mut shell = Shell::new(Vars::from_env(), cwd);
    crate::builtins::install(&mut shell);
    let vars = |name: &str| std::env::var(name).ok();
    let file = config_dir(&vars).map(|dir| dir.join("config.toml"));
    let mut checks = vec![config_check(file.as_deref())];
    let (config, _) = file.as_deref().map(Config::load).unwrap_or_default();
    crate::i18n::select(Some(&config), &vars);
    hzksh_api::ui::set_translator(|text| crate::i18n::tr(text).into_owned());
    checks.push(language_check());
    let scripts = file
        .as_deref()
        .map(crate::autoload::script_plugin_names)
        .unwrap_or_default();
    let names: Vec<&str> = compiled
        .iter()
        .map(|plugin| plugin.name())
        .chain(scripts.iter().map(String::as_str))
        .collect();
    checks.extend(safety_checks(&shell, &vars));
    checks.extend(rc_check(&vars));
    checks.extend(crash_check(&vars));
    checks.extend(wsl_health(&vars));
    checks.extend(wsl_checks(&vars));
    checks.extend(space_check(&vars));
    checks.extend(super::ai::check(&vars).map(|(all, title)| {
        let fix = if all { "" } else { "hzksh ai setup" };
        Check::new(Level::Ok, title, fix)
    }));
    checks.push(font_check(IconMode::from_config(&config)));
    checks.push(color_check(&vars));
    checks.push(locale_check(&vars));
    let binary = crate::builtins::current_binary().ok();
    checks.extend(shell_checks(binary.as_deref(), &vars));
    checks.extend(binary.as_deref().and_then(startup_check));
    if let Some(file) = &file {
        let plugins = crate::startup::load_plugins(&mut shell, compiled, file);
        let segments: Vec<&str> = shell
            .plugins
            .registry
            .segments
            .iter()
            .map(|segment| segment.item.name())
            .collect();
        let problems = config.problems(&names, &segments);
        if !problems.is_empty() && matches!(checks[0].level, Level::Ok) {
            let count = match problems.len() {
                1 => "1 problem".to_owned(),
                n => format!("{n} problems"),
            };
            checks[0] = Check::new(
                Level::Warn,
                format!("{} loads, with {count}", file.display()),
                "",
            );
        }
        let found = problems.into_iter().map(|problem| {
            let title = match problem.line {
                Some(line) => format!("line {line}: {}", problem.message),
                None => problem.message,
            };
            Check::new(Level::Warn, title, "")
        });
        checks.splice(1..1, found);
        checks.push(plugin_check(&plugins));
    }

    let color = std::io::stdout().is_terminal() && crate::error::no_color_unset();
    let paint = |sgr: &str, text: &str| match color {
        true => format!("\x1b[{sgr}m{text}\x1b[0m"),
        false => text.to_owned(),
    };
    let icons = crate::theme::current_icons();
    // On a terminal the marks follow the icon mode; piped, they stay plain.
    let mark = |glyph: &str, plain: &str| match color {
        true => icons.render(glyph).into_owned(),
        false => plain.to_owned(),
    };
    for check in &checks {
        use hzksh_api::icons::{MSG_FAIL, MSG_OK, MSG_WARN};
        let mark = match check.level {
            Level::Ok => paint("32", &mark(MSG_OK, "✓")),
            Level::Warn => paint("33", &mark(MSG_WARN, "!")),
            Level::Fail => paint("31", &mark(MSG_FAIL, "✗")),
        };
        println!("{mark} {}", crate::i18n::tr(&check.title));
        for line in check.fix.lines() {
            println!("  {}", paint("2", &crate::i18n::tr(line)));
        }
    }
    let problems = checks
        .iter()
        .filter(|check| check.level != Level::Ok)
        .count();
    let summary = match problems {
        0 => "nothing to fix".to_owned(),
        1 => "1 thing to look at".to_owned(),
        n => format!("{n} things to look at"),
    };
    println!("\n{}", crate::i18n::tr(&summary));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_utf8_locale_passes_and_the_first_set_decides() {
        let level = |pairs: &[(&str, &str)]| {
            super::locale_check(&|name| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            })
            .level
                == super::Level::Ok
        };
        assert!(level(&[("LANG", "pt_BR.UTF-8")]));
        assert!(level(&[("LANG", "C"), ("LC_CTYPE", "C.utf8")]));
        assert!(!level(&[("LANG", "en_US.UTF-8"), ("LC_ALL", "C")]));
        assert!(!level(&[]));
    }

    #[test]
    fn a_slow_start_is_reported() {
        use std::time::Duration;
        let level = |ms| super::startup_verdict(Duration::from_millis(ms)).level;
        assert!(level(100) == super::Level::Ok);
        assert!(level(101) == super::Level::Warn);
    }

    use super::*;

    #[test]
    fn colors_from_the_environment() {
        let env = |pairs: &'static [(&str, &str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        assert!(color_check(&env(&[("COLORTERM", "truecolor")])).level == Level::Ok);
        assert!(color_check(&env(&[("TERM", "xterm-256color")])).level == Level::Ok);
        assert!(color_check(&env(&[("TERM", "vt100")])).level == Level::Warn);
        assert!(
            color_check(&env(&[("NO_COLOR", "1"), ("COLORTERM", "truecolor")])).level
                == Level::Warn
        );
    }

    #[test]
    fn reports_slow_plugins_slowest_first() {
        let plugins = [
            ("fast", Duration::from_millis(1)),
            ("slow", Duration::from_millis(9)),
            ("slower", Duration::from_millis(20)),
        ];
        let check = plugin_check(&plugins);
        assert!(check.level == Level::Warn);
        assert_eq!(check.title, "slow to load: slower (20.0 ms), slow (9.0 ms)");
        assert!(plugin_check(&plugins[..1]).level == Level::Ok);
    }
}
