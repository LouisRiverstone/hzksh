//! Windows paths inside WSL: `C:\Users\me` is `/mnt/c/Users/me`, and
//! `\\wsl.localhost\<distro>\home\me` is `/home/me`.

/// The Linux form of a Windows path; None when `text` is not one.
/// `distro` is this WSL distribution: its own `\\wsl.localhost` paths
/// become Linux paths, another distribution's do not.
pub fn to_linux(text: &str, distro: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() >= 3
        && chars[0].is_ascii_alphabetic()
        && chars[1] == ':'
        && matches!(chars[2], '\\' | '/')
    {
        let rest: String = chars[3..].iter().collect();
        let rest = rest.replace('\\', "/");
        let drive = chars[0].to_ascii_lowercase();
        return Some(format!("/mnt/{drive}/{}", rest.trim_start_matches('/')));
    }
    let unc = text
        .strip_prefix("\\\\wsl.localhost\\")
        .or_else(|| text.strip_prefix("\\\\wsl$\\"))?;
    let (name, rest) = unc.split_once('\\').unwrap_or((unc, ""));
    if !name.eq_ignore_ascii_case(distro) {
        return None;
    }
    Some(format!("/{}", rest.replace('\\', "/")))
}

/// Whether `arg` reads as a Linux path to hand a Windows program in its
/// Windows form: absolute, and there (or in a folder that is there, for a
/// file about to be made). `/c` of `cmd /c` is not.
pub fn is_linux_path(arg: &str) -> bool {
    let path = std::path::Path::new(arg);
    if !arg.starts_with('/') {
        return false;
    }
    if path.exists() {
        return true;
    }
    let deep = arg.trim_end_matches('/').matches('/').count() >= 2;
    deep && path.parent().is_some_and(std::path::Path::is_dir)
}

/// The arguments of a Windows program with their Linux paths in Windows
/// form (`notepad.exe ~/notes.txt` gets `\\wsl.localhost\...`).
pub fn windows_args(args: &[String], distro: &str) -> Vec<String> {
    args.iter()
        .map(|arg| match is_linux_path(arg) {
            true => hzksh_api::paths::to_windows(arg, distro).unwrap_or_else(|| arg.clone()),
            false => arg.clone(),
        })
        .collect()
}

/// A program Windows runs: in a Windows folder, or named `.exe` and the like.
pub fn is_windows_program(path: &std::path::Path) -> bool {
    let in_windows = path
        .parent()
        .and_then(std::path::Path::to_str)
        .is_some_and(crate::wsl_path::is_windows_dir);
    in_windows
        || path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(crate::wsl_path::is_program)
}

/// The Windows folders `@winhome`, `@desktop`, `@documents` and
/// `@downloads` stand for, from `%USERPROFILE%` (asked of Windows once and
/// kept in the data folder).
pub fn known_folder(name: &str, data: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let sub = match name {
        "winhome" => "",
        "desktop" => "Desktop",
        "documents" => "Documents",
        "downloads" => "Downloads",
        _ => return None,
    };
    let home = windows_home(data)?;
    if sub.is_empty() {
        return Some(home);
    }
    // Folders synced to OneDrive move inside it.
    let plain = home.join(sub);
    let synced = home.join("OneDrive").join(sub);
    Some(match !plain.is_dir() && synced.is_dir() {
        true => synced,
        false => plain,
    })
}

pub const KNOWN_FOLDERS: [&str; 4] = ["winhome", "desktop", "documents", "downloads"];

fn windows_home(data: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let kept = data.map(|dir| dir.join("hzksh/windows-home"));
    if let Some(text) = kept
        .as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok())
        && !text.trim().is_empty()
    {
        return Some(std::path::PathBuf::from(text.trim()));
    }
    // From a Windows folder, so cmd does not warn about a UNC current dir.
    let output = std::process::Command::new("cmd.exe")
        .args(["/d", "/c", "echo %USERPROFILE%"])
        .current_dir("/mnt/c")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let windows = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let linux = to_linux(&windows, "")?;
    if let Some(file) = kept {
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, &linux);
    }
    Some(std::path::PathBuf::from(linux))
}

/// A program from `C:\\Windows\\System32` (no `PATH` search), run from a
/// Windows folder so it does not warn about a `\\\\wsl.localhost` one.
fn system_program(name: &str) -> std::process::Command {
    let full = std::path::Path::new("/mnt/c/Windows/System32").join(name);
    let mut command = match full.is_file() {
        true => std::process::Command::new(full),
        false => std::process::Command::new(name),
    };
    if std::path::Path::new("/mnt/c").is_dir() {
        command.current_dir("/mnt/c");
    }
    command
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

/// The lines `reg.exe query KEY [ARGS]` prints, `\r` removed.
fn registry(key: &str, args: &[&str]) -> Vec<String> {
    let Ok(output) = system_program("reg.exe")
        .arg("query")
        .arg(key)
        .args(args)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.trim_end_matches('\r').to_owned())
        .collect()
}

/// Each WSL distribution Windows knows, with its virtual disk, from the
/// lines of `reg.exe query ...\Lxss /s`.
pub fn distro_disks(lines: &[String]) -> Vec<(String, String)> {
    let mut disks = Vec::new();
    let mut name = None;
    let mut base = None;
    let mut file = None;
    let flush = |name: &mut Option<String>,
                 base: &mut Option<String>,
                 file: &mut Option<String>,
                 disks: &mut Vec<(String, String)>| {
        if let (Some(name), Some(base)) = (name.take(), base.take()) {
            let base = base
                .trim_start_matches(r"\\?\")
                .trim_end_matches('\\')
                .to_owned();
            let file = file.take().unwrap_or_else(|| "ext4.vhdx".to_owned());
            disks.push((name, format!("{base}\\{file}")));
        }
        *file = None;
    };
    for line in lines {
        if line.starts_with("HKEY_") {
            flush(&mut name, &mut base, &mut file, &mut disks);
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let value = || {
            line.split_once("REG_SZ")
                .map(|(_, value)| value.trim().to_owned())
        };
        match fields.first() {
            Some(&"DistributionName") => name = value(),
            Some(&"BasePath") => base = value(),
            Some(&"VhdFileName") => file = value(),
            _ => {}
        }
    }
    flush(&mut name, &mut base, &mut file, &mut disks);
    disks
}

/// The virtual disk of `distro` as a Linux path (`/mnt/c/.../ext4.vhdx`).
pub fn distro_disk(distro: &str) -> Option<std::path::PathBuf> {
    let lines = registry(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss",
        &["/s"],
    );
    let (_, path) = distro_disks(&lines)
        .into_iter()
        .find(|(name, _)| name == distro)?;
    to_linux(&path, distro).map(std::path::PathBuf::from)
}

/// Every distribution's virtual disk as a Linux path: (name, path).
pub fn all_disks(distro: &str) -> Vec<(String, std::path::PathBuf)> {
    let lines = registry(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss",
        &["/s"],
    );
    distro_disks(&lines)
        .into_iter()
        .filter_map(|(name, path)| Some((name, std::path::PathBuf::from(to_linux(&path, distro)?))))
        .collect()
}

/// `WSLENV` entries: the name and its flags (`PATH/l` → `("PATH", "l")`).
pub fn wslenv_entries(value: &str) -> Vec<(String, String)> {
    value
        .split(':')
        .filter(|entry| !entry.is_empty())
        .map(|entry| match entry.split_once('/') {
            Some((name, flags)) => (name.to_owned(), flags.to_owned()),
            None => (entry.to_owned(), String::new()),
        })
        .collect()
}

/// Whether Windows uses its light mode for apps, for `theme = "auto"` when
/// the terminal does not tell its background.
pub fn windows_light() -> Option<bool> {
    let lines = registry(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        &["/v", "AppsUseLightTheme"],
    );
    let value = lines
        .iter()
        .find_map(|line| line.split("REG_DWORD").nth(1))?;
    Some(value.trim() != "0x0")
}

/// The upper half (bytes 128 to 255) of the code pages Windows consoles
/// write in Western Europe and the Americas.
const CP850: &str = "\u{c7}\u{fc}\u{e9}\u{e2}\u{e4}\u{e0}\u{e5}\u{e7}\u{ea}\u{eb}\u{e8}\u{ef}\u{ee}\u{ec}\u{c4}\u{c5}\u{c9}\u{e6}\u{c6}\u{f4}\u{f6}\u{f2}\u{fb}\u{f9}\u{ff}\u{d6}\u{dc}\u{f8}\u{a3}\u{d8}\u{d7}\u{192}\u{e1}\u{ed}\u{f3}\u{fa}\u{f1}\u{d1}\u{aa}\u{ba}\u{bf}\u{ae}\u{ac}\u{bd}\u{bc}\u{a1}\u{ab}\u{bb}\u{2591}\u{2592}\u{2593}\u{2502}\u{2524}\u{c1}\u{c2}\u{c0}\u{a9}\u{2563}\u{2551}\u{2557}\u{255d}\u{a2}\u{a5}\u{2510}\u{2514}\u{2534}\u{252c}\u{251c}\u{2500}\u{253c}\u{e3}\u{c3}\u{255a}\u{2554}\u{2569}\u{2566}\u{2560}\u{2550}\u{256c}\u{a4}\u{f0}\u{d0}\u{ca}\u{cb}\u{c8}\u{131}\u{cd}\u{ce}\u{cf}\u{2518}\u{250c}\u{2588}\u{2584}\u{a6}\u{cc}\u{2580}\u{d3}\u{df}\u{d4}\u{d2}\u{f5}\u{d5}\u{b5}\u{fe}\u{de}\u{da}\u{db}\u{d9}\u{fd}\u{dd}\u{af}\u{b4}\u{ad}\u{b1}\u{2017}\u{be}\u{b6}\u{a7}\u{f7}\u{b8}\u{b0}\u{a8}\u{b7}\u{b9}\u{b3}\u{b2}\u{25a0}\u{a0}";
const CP437: &str = "\u{c7}\u{fc}\u{e9}\u{e2}\u{e4}\u{e0}\u{e5}\u{e7}\u{ea}\u{eb}\u{e8}\u{ef}\u{ee}\u{ec}\u{c4}\u{c5}\u{c9}\u{e6}\u{c6}\u{f4}\u{f6}\u{f2}\u{fb}\u{f9}\u{ff}\u{d6}\u{dc}\u{a2}\u{a3}\u{a5}\u{20a7}\u{192}\u{e1}\u{ed}\u{f3}\u{fa}\u{f1}\u{d1}\u{aa}\u{ba}\u{bf}\u{2310}\u{ac}\u{bd}\u{bc}\u{a1}\u{ab}\u{bb}\u{2591}\u{2592}\u{2593}\u{2502}\u{2524}\u{2561}\u{2562}\u{2556}\u{2555}\u{2563}\u{2551}\u{2557}\u{255d}\u{255c}\u{255b}\u{2510}\u{2514}\u{2534}\u{252c}\u{251c}\u{2500}\u{253c}\u{255e}\u{255f}\u{255a}\u{2554}\u{2569}\u{2566}\u{2560}\u{2550}\u{256c}\u{2567}\u{2568}\u{2564}\u{2565}\u{2559}\u{2558}\u{2552}\u{2553}\u{256b}\u{256a}\u{2518}\u{250c}\u{2588}\u{2584}\u{258c}\u{2590}\u{2580}\u{3b1}\u{df}\u{393}\u{3c0}\u{3a3}\u{3c3}\u{b5}\u{3c4}\u{3a6}\u{398}\u{3a9}\u{3b4}\u{221e}\u{3c6}\u{3b5}\u{2229}\u{2261}\u{b1}\u{2265}\u{2264}\u{2320}\u{2321}\u{f7}\u{2248}\u{b0}\u{2219}\u{b7}\u{221a}\u{207f}\u{b2}\u{25a0}\u{a0}";

/// Windows console programs that only print: their output is converted.
/// The shells (`cmd` with no `/c`, `powershell`) keep the console.
const CONSOLE_TOOLS: [&str; 28] = [
    "arp",
    "attrib",
    "certutil",
    "driverquery",
    "findstr",
    "getmac",
    "hostname",
    "icacls",
    "ipconfig",
    "net",
    "netsh",
    "netstat",
    "nslookup",
    "pathping",
    "ping",
    "reg",
    "robocopy",
    "route",
    "sc",
    "schtasks",
    "systeminfo",
    "taskkill",
    "tasklist",
    "tracert",
    "where",
    "whoami",
    "wmic",
    "xcopy",
];

fn upper_half(page: &str) -> Option<Vec<char>> {
    match page {
        "850" => Some(CP850.chars().collect()),
        "437" => Some(CP437.chars().collect()),
        _ => None,
    }
}

/// Text in `page` as UTF-8, and `\r\n` as `\n` when it goes to a file or a
/// pipe rather than a terminal.
pub fn from_code_page(bytes: &[u8], table: &[char], unix_lines: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8);
    let mut buffer = [0u8; 4];
    for (at, byte) in bytes.iter().enumerate() {
        if unix_lines && *byte == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
            continue;
        }
        match byte
            .checked_sub(128)
            .and_then(|index| table.get(usize::from(index)))
        {
            Some(c) => out.extend_from_slice(c.encode_utf8(&mut buffer).as_bytes()),
            None => out.push(*byte),
        }
    }
    out
}

/// The program, when it is a console tool whose output is converted:
/// `cmd.exe` only with `/c` (a command, not the prompt).
pub fn converts_output(path: &std::path::Path, args: &[String]) -> bool {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let stem = name.strip_suffix(".exe").unwrap_or(&name);
    match stem {
        "cmd" => args.iter().any(|arg| arg.eq_ignore_ascii_case("/c")),
        _ => CONSOLE_TOOLS.contains(&stem),
    }
}

/// The console code page of Windows (`850`), kept like the language.
pub fn kept_code_page(data: Option<&std::path::Path>) -> Option<String> {
    kept(data, "windows-code-page", false, || {
        let lines = registry(
            r"HKLM\SYSTEM\CurrentControlSet\Control\Nls\CodePage",
            &["/v", "OEMCP"],
        );
        lines
            .iter()
            .find_map(|line| line.split("REG_SZ").nth(1))
            .map(|page| page.trim().to_owned())
    })
}

/// A value asked to Windows once and kept in `<data>/hzksh/<name>`.
fn kept(
    data: Option<&std::path::Path>,
    name: &str,
    refresh: bool,
    ask: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let file = data.map(|dir| dir.join("hzksh").join(name));
    if !refresh
        && let Some(text) = file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok())
    {
        return Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    }
    let value = ask()?;
    if let Some(file) = file {
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, &value);
    }
    Some(value)
}

/// `hzksh --windows-console PAGE PROGRAM [ARGS...]`: runs the program with
/// its output and errors converted from the console code page, and ends
/// with its status.
pub fn console_filter(args: &[String]) -> std::process::ExitCode {
    use std::io::{Read, Write};
    use std::os::unix::process::ExitStatusExt;
    let [page, program, rest @ ..] = args else {
        return std::process::ExitCode::from(2);
    };
    let table = upper_half(page).unwrap_or_default();
    let spawned = std::process::Command::new(program)
        .args(rest)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            eprintln!("hzksh: {program}: {error}");
            return std::process::ExitCode::from(127);
        }
    };
    let copy = |mut from: Box<dyn Read + Send>,
                to_terminal: bool,
                mut to: Box<dyn Write + Send>,
                table: Vec<char>| {
        std::thread::spawn(move || {
            let mut buffer = [0u8; 8192];
            while let Ok(read) = from.read(&mut buffer) {
                if read == 0 {
                    break;
                }
                let text = from_code_page(&buffer[..read], &table, !to_terminal);
                if to.write_all(&text).and_then(|()| to.flush()).is_err() {
                    break;
                }
            }
        })
    };
    let out_tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    let err_tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    let threads = [
        child.stdout.take().map(|out| {
            copy(
                Box::new(out),
                out_tty,
                Box::new(std::io::stdout()),
                table.clone(),
            )
        }),
        child.stderr.take().map(|err| {
            copy(
                Box::new(err),
                err_tty,
                Box::new(std::io::stderr()),
                table.clone(),
            )
        }),
    ];
    let status = child.wait();
    for thread in threads.into_iter().flatten() {
        let _ = thread.join();
    }
    let code = match status {
        Ok(status) => status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        Err(_) => 1,
    };
    std::process::ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// How a Windows script runs: `powershell.exe -File` for `.ps1`,
/// `cmd.exe /c` for `.bat` and `.cmd`. None for anything else.
pub fn script_interpreter(
    path: &std::path::Path,
) -> Option<(&'static str, &'static [&'static str])> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "ps1" => Some((
            "powershell.exe",
            &["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"],
        )),
        "bat" | "cmd" => Some(("cmd.exe", &["/d", "/c"])),
        _ => None,
    }
}

/// A folder on a Windows drive (`/mnt/c/...`), where `cmd.exe` can start.
pub fn on_windows_drive(dir: &std::path::Path) -> bool {
    dir.to_str()
        .and_then(|text| text.strip_prefix("/mnt/"))
        .is_some_and(|rest| {
            let mut chars = rest.chars();
            chars.next().is_some_and(|c| c.is_ascii_alphabetic())
                && chars.next().is_none_or(|c| c == '/')
        })
}

/// The default gateway in `/proc/net/route` (`Gateway` is hex, little
/// endian): under WSL's NAT, the Windows host.
pub fn gateway(table: &str) -> Option<std::net::Ipv4Addr> {
    table.lines().skip(1).find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.get(1) != Some(&"00000000") {
            return None;
        }
        let raw = u32::from_str_radix(fields.get(2)?, 16).ok()?;
        (raw != 0).then(|| std::net::Ipv4Addr::from(raw.to_le_bytes()))
    })
}

/// `networkingMode` in the `.wslconfig` of the Windows user, read only when
/// that folder is already known (no Windows program runs for it).
pub fn networking_mode(data: Option<&std::path::Path>) -> Option<String> {
    let kept = data?.join("hzksh/windows-home");
    let home = std::fs::read_to_string(kept).ok()?;
    let text =
        std::fs::read_to_string(std::path::Path::new(home.trim()).join(".wslconfig")).ok()?;
    ini_value(&text, "wsl2", "networkingMode").map(|mode| mode.to_ascii_lowercase())
}

/// The networking mode kept in `<data>/hzksh/wsl-networking`, read from
/// `.wslconfig` the first time: that file is on the Windows disk, where
/// even finding it missing costs a few tenths of a millisecond, too much
/// for every shell that starts. `hzksh doctor` reads it again.
pub fn kept_networking_mode(data: Option<&std::path::Path>, refresh: bool) -> String {
    kept(data, "wsl-networking", refresh, || {
        Some(networking_mode(data).unwrap_or_else(|| "nat".to_owned()))
    })
    .unwrap_or_else(|| "nat".to_owned())
}

/// The address of Windows as seen from here: `127.0.0.1` in mirrored mode,
/// else the NAT gateway.
pub fn windows_host(data: Option<&std::path::Path>) -> Option<String> {
    if kept_networking_mode(data, false) == "mirrored" {
        return Some("127.0.0.1".to_owned());
    }
    let table = std::fs::read_to_string("/proc/net/route").ok()?;
    gateway(&table).map(|address| address.to_string())
}

/// The first display language of the Windows user (`pt-BR`).
pub fn windows_language() -> Option<String> {
    let lines = registry(
        r"HKCU\Control Panel\International\User Profile",
        &["/v", "Languages"],
    );
    let value = lines
        .iter()
        .find_map(|line| line.split("REG_MULTI_SZ").nth(1))?;
    let first = value.trim().split("\\0").next()?.trim();
    (!first.is_empty()).then(|| first.to_owned())
}

/// The language kept in `<data>/hzksh/windows-language`, asked to Windows
/// the first time (`reg.exe` costs a few hundredths of a second, too much
/// for every `hzksh -c`). `hzksh doctor` asks again.
pub fn kept_windows_language(data: Option<&std::path::Path>, refresh: bool) -> Option<String> {
    kept(data, "windows-language", refresh, windows_language)
}

/// The Windows user's folder, only when it is already kept in
/// `<data>/hzksh/windows-home` (nothing runs to find it).
pub fn kept_windows_home(data: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    let text = std::fs::read_to_string(data?.join("hzksh/windows-home")).ok()?;
    let home = text.trim();
    (!home.is_empty()).then(|| std::path::PathBuf::from(home))
}

/// `Windows 11 Pro 24H2 (build 26100)` from the lines of `reg.exe query`
/// of `CurrentVersion`. Windows 11 still calls itself "Windows 10" there:
/// the build tells them apart.
pub fn windows_version_from(lines: &[String]) -> Option<String> {
    let field = |key: &str| {
        lines.iter().find_map(|line| {
            let (name, value) = line.split_once("REG_SZ")?;
            (name.trim() == key).then(|| value.trim().to_owned())
        })
    };
    let mut name = field("ProductName")?;
    let build = field("CurrentBuild").unwrap_or_default();
    if build.parse::<u32>().is_ok_and(|build| build >= 22000) {
        name = name.replace("Windows 10", "Windows 11");
    }
    let mut text = name;
    if let Some(release) = field("DisplayVersion") {
        text.push_str(&format!(" {release}"));
    }
    if !build.is_empty() {
        text.push_str(&format!(" (build {build})"));
    }
    Some(text)
}

/// The Windows version kept in `<data>/hzksh/windows-version`, asked to
/// the registry once and then read from there.
pub fn kept_windows_version(data: Option<&std::path::Path>, refresh: bool) -> Option<String> {
    kept(data, "windows-version", refresh, || {
        windows_version_from(&registry(
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            &[],
        ))
    })
}

/// Windows' offset from UTC right now, in minutes (`-180` in Brasília),
/// and the name of its time zone.
pub fn windows_utc_offset() -> Option<(i64, String)> {
    let lines = registry(
        r"HKLM\SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
        &[],
    );
    let field = |name: &str| {
        lines.iter().find_map(|line| {
            let (key, rest) = line.trim().split_once(char::is_whitespace)?;
            (key == name).then(|| {
                rest.split_whitespace()
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
        })
    };
    let bias = field("ActiveTimeBias")?;
    let bias = u32::from_str_radix(bias.trim_start_matches("0x"), 16).ok()?;
    // A DWORD: UTC+3 is a bias of -180, written as 0xffffff4c.
    let bias = i64::from(bias as i32);
    Some((-bias, field("TimeZoneKeyName").unwrap_or_default()))
}

/// The family a font file of the Nerd Fonts project belongs to:
/// `GeistMonoNerdFontMono-Bold.otf` is `GeistMono Nerd Font Mono`.
fn nerd_family(file: &str) -> Option<String> {
    let name = file.rsplit(['\\', '/']).next()?;
    let stem = name.split(['-', '.']).next()?;
    let (base, rest) = stem.split_once("NerdFont")?;
    let suffix = match rest {
        "Mono" => " Mono",
        "Propo" => " Propo",
        _ => "",
    };
    (!base.is_empty()).then(|| format!("{base} Nerd Font{suffix}"))
}

/// The registry line of an installed font: its name and its file.
fn font_line(line: &str) -> Option<(&str, &str)> {
    let (name, file) = line.split_once("REG_SZ")?;
    Some((name.trim(), file.trim()))
}

/// Nerd Font families installed on Windows (for everyone or for this
/// user), the plain ones before their `Mono` and `Propo` cuts.
pub fn nerd_fonts() -> Vec<String> {
    let keys = [
        r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts",
        r"HKLM\Software\Microsoft\Windows NT\CurrentVersion\Fonts",
    ];
    let mut families: Vec<String> = keys
        .iter()
        .flat_map(|key| registry(key, &[]))
        .filter_map(|line| font_line(&line).and_then(|(_, file)| nerd_family(file)))
        .collect();
    families.sort_by_key(|family| {
        (
            family.ends_with(" Mono") || family.ends_with(" Propo"),
            family.clone(),
        )
    });
    families.dedup();
    families
}

/// The port a `netstat -ano` line listens on, the pid holding it and
/// whether it is UDP: `  TCP  0.0.0.0:3000  0.0.0.0:0  LISTENING  4242`.
/// A listener is told by its empty foreign address: the state word is in
/// Windows' language, and may be two words.
fn listener(line: &str) -> Option<(u16, u32, bool)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let (local, pid, udp) = match fields.as_slice() {
        ["TCP", local, "0.0.0.0:0" | "[::]:0", _, .., pid] => (*local, *pid, false),
        ["UDP", local, _, pid] => (*local, *pid, true),
        _ => return None,
    };
    let port = local.rsplit(':').next()?.parse().ok()?;
    Some((port, pid.parse().ok()?, udp))
}

/// A `tasklist /FO CSV /NH` line's program name: `"node.exe","4242",...`.
fn task_name(line: &str) -> Option<String> {
    let name = line.split("\",\"").next()?.trim_start_matches('"');
    (!name.is_empty() && !name.starts_with("INFO:")).then(|| name.to_owned())
}

/// Windows programs listening on `port`, by pid and name, and whether only
/// over UDP. WSL's own
/// forwarder (`wslrelay.exe`) is left out: it stands for a Linux process.
pub fn windows_listeners(port: u16) -> Vec<(u32, String, bool)> {
    let Ok(output) = system_program("netstat.exe").arg("-ano").output() else {
        return Vec::new();
    };
    let mut pids: Vec<(u32, bool)> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(listener)
        .filter(|(on, pid, _)| *on == port && *pid != 0)
        .map(|(_, pid, udp)| (pid, udp))
        .collect();
    // A pid on both counts as TCP, which sorts first.
    pids.sort_unstable();
    pids.dedup_by_key(|(pid, _)| *pid);
    pids.into_iter()
        .filter_map(|(pid, udp)| {
            let output = system_program("tasklist.exe")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&output.stdout)
                .lines()
                .find_map(task_name)?;
            (name != "wslrelay.exe").then_some((pid, name, udp))
        })
        .collect()
}

/// Stops a Windows program (`taskkill /F`).
pub fn stop_windows(pid: u32) -> bool {
    system_program("taskkill.exe")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdout(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// How many seconds the Linux clock runs ahead of Windows' (negative when
/// behind): Windows stamps a file it creates with its own clock.
pub fn clock_offset(data: Option<&std::path::Path>) -> Option<i64> {
    let temp = local_app_data(data)?.join("Temp");
    let file = temp.join("hzksh-clock");
    let _ = std::fs::remove_file(&file);
    // Run in that folder: a path with quotes would not survive the trip
    // to Windows' command line.
    system_program("cmd.exe")
        .args(["/d", "/c", "type", "nul", ">", "hzksh-clock"])
        .current_dir(&temp)
        .stdout(std::process::Stdio::null())
        .status()
        .ok()?;
    let now = std::time::SystemTime::now();
    let stamped = std::fs::metadata(&file)
        .and_then(|meta| meta.modified())
        .ok();
    let _ = std::fs::remove_file(&file);
    let seconds = |time: std::time::SystemTime| {
        time.duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
    };
    Some(seconds(now) - seconds(stamped?))
}

/// `key` under `[section]` of an ini file such as `/etc/wsl.conf` or
/// `.wslconfig`, case ignored.
pub fn ini_value(text: &str, section: &str, key: &str) -> Option<String> {
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line
            .strip_prefix('[')
            .and_then(|rest| rest.strip_suffix(']'))
        {
            current = name.trim().to_ascii_lowercase();
            continue;
        }
        if current != section.to_ascii_lowercase() {
            continue;
        }
        if let Some((name, value)) = line.split_once('=')
            && name.trim().eq_ignore_ascii_case(key)
        {
            return Some(value.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// The Windows user's folder (`%USERPROFILE%`), as a Linux path.
pub fn user_folder(data: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    windows_home(data)
}

/// `%LOCALAPPDATA%`, as a Linux path.
pub fn local_app_data(data: Option<&std::path::Path>) -> Option<std::path::PathBuf> {
    Some(windows_home(data)?.join("AppData/Local"))
}

/// The distribution's name, when the shell runs inside WSL.
pub fn distro(var: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    var("WSL_DISTRO_NAME").filter(|name| !name.is_empty())
}

/// `line` with each word that is a Windows path (bare, or wholly inside
/// quotes, as Windows' "copy as path" gives it) in its Linux form. None
/// when nothing changes, or when the command is a Windows program, which
/// wants Windows paths.
pub fn convert_line(line: &str, distro: &str) -> Option<String> {
    let words = words(line);
    let first = words.first()?;
    if first.text.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    let mut out = String::with_capacity(line.len());
    let mut last = 0;
    let mut changed = false;
    for word in &words {
        let Some(linux) = to_linux(&word.text, distro) else {
            continue;
        };
        out.push_str(&line[last..word.start]);
        out.push_str(&quoted(&linux));
        last = word.end;
        changed = true;
    }
    if !changed {
        return None;
    }
    out.push_str(&line[last..]);
    Some(out)
}

struct Word {
    text: String,
    start: usize,
    end: usize,
}

/// The words of `line` that are bare or wholly in one pair of quotes.
/// Words mixing both are left out: they are not pasted paths.
fn words(line: &str) -> Vec<Word> {
    let mut found = Vec::new();
    let bytes = line.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at].is_ascii_whitespace() {
            at += 1;
            continue;
        }
        let start = at;
        let quote = matches!(bytes[at], b'"' | b'\'').then_some(bytes[at]);
        let (text, end) = match quote {
            Some(quote) => match line[start + 1..].find(char::from(quote)) {
                Some(close) => {
                    let end = start + 1 + close + 1;
                    (line[start + 1..end - 1].to_owned(), end)
                }
                None => (String::new(), bytes.len()),
            },
            None => {
                let end = line[start..]
                    .find(|c: char| c.is_whitespace() || "|;&<>()".contains(c))
                    // At least the first character, whole: it may be a
                    // blank of several bytes.
                    .map_or(bytes.len(), |offset| {
                        start + offset.max(line[start..].chars().next().map_or(1, char::len_utf8))
                    });
                (line[start..end].to_owned(), end)
            }
        };
        let whole = end >= bytes.len()
            || bytes[end].is_ascii_whitespace()
            || b"|;&<>()".contains(&bytes[end]);
        let mixed = quote.is_none() && text.contains(['"', '\'']);
        if whole && !mixed && !text.is_empty() {
            found.push(Word { text, start, end });
        }
        // The rest of a word that mixes quoted and bare parts.
        at = match whole {
            true => end,
            false => line[end..]
                .find(|c: char| c.is_whitespace())
                .map_or(bytes.len(), |offset| end + offset),
        };
    }
    found
}

/// `path` as one shell word.
fn quoted(path: &str) -> String {
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c));
    match plain {
        true => path.to_owned(),
        false => format!("'{}'", path.replace('\'', r"'\''")),
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_networking_mode_is_kept_until_doctor_reads_it_again() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-wsl-mode-{}", std::process::id())),
        );
        let windows = root.join("windows");
        let data = root.join("data");
        std::fs::create_dir_all(data.join("hzksh")).unwrap();
        std::fs::create_dir_all(&windows).unwrap();
        std::fs::write(
            data.join("hzksh/windows-home"),
            windows.to_string_lossy().as_bytes(),
        )
        .unwrap();
        std::fs::write(
            windows.join(".wslconfig"),
            "[wsl2]\nnetworkingMode=mirrored\n",
        )
        .unwrap();
        assert_eq!(kept_networking_mode(Some(&data), false), "mirrored");
        std::fs::write(windows.join(".wslconfig"), "[wsl2]\n").unwrap();
        assert_eq!(kept_networking_mode(Some(&data), false), "mirrored");
        assert_eq!(kept_networking_mode(Some(&data), true), "nat");
        assert_eq!(kept_networking_mode(Some(&data), false), "nat");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn each_distribution_has_its_disk() {
        let lines: Vec<String> = [
            r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Lxss",
            r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Lxss\{c367}",
            r"    DistributionName    REG_SZ    docker-desktop",
            r"    BasePath    REG_SZ    \\?\C:\Users\me\AppData\Local\Docker\wsl\main",
            r"    VhdFileName    REG_SZ    ext4.vhdx",
            r"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Lxss\{ced1}",
            r"    DistributionName    REG_SZ    Ubuntu",
            r"    BasePath    REG_SZ    C:\Users\me\AppData\Local\Packages\Ubuntu\LocalState",
        ]
        .iter()
        .map(|line| (*line).to_owned())
        .collect();
        assert_eq!(
            distro_disks(&lines),
            [
                (
                    "docker-desktop".to_owned(),
                    r"C:\Users\me\AppData\Local\Docker\wsl\main\ext4.vhdx".to_owned()
                ),
                (
                    "Ubuntu".to_owned(),
                    r"C:\Users\me\AppData\Local\Packages\Ubuntu\LocalState\ext4.vhdx".to_owned()
                ),
            ]
        );
        assert_eq!(
            wslenv_entries("WT_SESSION:PROJ/p::GOPATH/l"),
            [
                ("WT_SESSION".to_owned(), String::new()),
                ("PROJ".to_owned(), "p".to_owned()),
                ("GOPATH".to_owned(), "l".to_owned())
            ]
        );
    }

    #[test]
    fn the_gateway_comes_from_the_route_table() {
        let table = "Iface\tDestination\tGateway \tFlags\n\
                     eth0\t00000000\t01901CAC\t0003\n\
                     eth0\t00901CAC\t00000000\t0001\n";
        assert_eq!(
            gateway(table),
            Some(std::net::Ipv4Addr::new(172, 28, 144, 1))
        );
        assert_eq!(gateway("Iface\tDestination\tGateway\n"), None);
    }

    #[test]
    fn console_text_comes_back_as_utf8() {
        let table = upper_half("850").unwrap();
        // "específico de conexão" as ipconfig writes it.
        let bytes = b"espec\xa1fico de conex\xc6o\r\n";
        assert_eq!(
            String::from_utf8(from_code_page(bytes, &table, true)).unwrap(),
            "específico de conexão\n"
        );
        assert_eq!(
            String::from_utf8(from_code_page(bytes, &table, false)).unwrap(),
            "específico de conexão\r\n"
        );
        assert_eq!(upper_half("437").unwrap()[0x82 - 128], 'é');
        assert!(converts_output(
            std::path::Path::new("/mnt/c/Windows/System32/ipconfig.exe"),
            &[]
        ));
        assert!(converts_output(
            std::path::Path::new("/x/cmd.exe"),
            &["/C".to_owned(), "dir".to_owned()]
        ));
        assert!(!converts_output(std::path::Path::new("/x/cmd.exe"), &[]));
        assert!(!converts_output(
            std::path::Path::new("/x/powershell.exe"),
            &[]
        ));
        assert_eq!(
            script_interpreter(std::path::Path::new("/a/b.PS1")).map(|(p, _)| p),
            Some("powershell.exe")
        );
        assert_eq!(script_interpreter(std::path::Path::new("/a/b.sh")), None);
        assert!(on_windows_drive(std::path::Path::new("/mnt/c/Users")));
        assert!(!on_windows_drive(std::path::Path::new("/mnt/wslg")));
    }

    #[test]
    fn windows_tables_and_ini_files_read_right() {
        assert_eq!(
            listener("  TCP    0.0.0.0:3000           0.0.0.0:0              LISTENING       4242"),
            Some((3000, 4242, false))
        );
        assert_eq!(
            listener("  TCP    [::]:8080              [::]:0                 LISTENING       17"),
            Some((8080, 17, false))
        );
        assert_eq!(
            listener("  TCP    127.0.0.1:3000         127.0.0.1:50000        ESTABLISHED     4242"),
            None
        );
        for localized in ["ESCUTANDO", "ABHÖREN", "À L'ÉCOUTE"] {
            assert_eq!(
                listener(&format!(
                    "  TCP    0.0.0.0:80   0.0.0.0:0   {localized}   7"
                )),
                Some((80, 7, false))
            );
        }
        assert_eq!(
            listener("  UDP    0.0.0.0:5353           *:*                                    900"),
            Some((5353, 900, true))
        );
        assert_eq!(
            task_name("\"node.exe\",\"4242\",\"Console\",\"1\",\"50.000 K\""),
            Some("node.exe".to_owned())
        );
        assert_eq!(
            task_name("INFO: No tasks are running which match the specified criteria."),
            None
        );
        let conf = "[boot]\nsystemd=true\n# x\n[interop]\nappendWindowsPath = false\n";
        assert_eq!(ini_value(conf, "boot", "systemd").as_deref(), Some("true"));
        assert_eq!(
            ini_value(conf, "interop", "appendwindowspath").as_deref(),
            Some("false")
        );
        assert_eq!(ini_value(conf, "boot", "appendWindowsPath"), None);
    }

    #[test]
    fn nerd_font_files_name_their_family() {
        assert_eq!(
            nerd_family(
                r"C:\Users\me\AppData\Local\Microsoft\Windows\Fonts\GeistMonoNerdFont-Bold.otf"
            )
            .as_deref(),
            Some("GeistMono Nerd Font")
        );
        assert_eq!(
            nerd_family("JetBrainsMonoNerdFontMono-Regular.ttf").as_deref(),
            Some("JetBrainsMono Nerd Font Mono")
        );
        assert_eq!(
            nerd_family("MesloLGSNerdFontPropo-Italic.ttf").as_deref(),
            Some("MesloLGS Nerd Font Propo")
        );
        assert_eq!(nerd_family("consola.ttf"), None);
        let line =
            "    GeistMono NF Bold (TrueType)    REG_SZ    C:\\Fonts\\GeistMonoNerdFont-Bold.otf";
        assert_eq!(
            font_line(line),
            Some((
                "GeistMono NF Bold (TrueType)",
                "C:\\Fonts\\GeistMonoNerdFont-Bold.otf"
            ))
        );
    }

    #[test]
    fn windows_programs_get_their_paths_in_windows_form() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-wsl-args-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notes.txt");
        std::fs::write(&file, "").unwrap();
        let file_text = file.display().to_string();
        let new_text = dir.join("new.txt").display().to_string();
        let args: Vec<String> = [
            file_text.as_str(),
            "/c",
            new_text.as_str(),
            "plain.txt",
            "-n",
        ]
        .map(str::to_owned)
        .to_vec();
        let out = windows_args(&args, "Ubuntu");
        assert!(
            out[0].starts_with(r"\\wsl.localhost\Ubuntu\") && out[0].ends_with(r"\notes.txt"),
            "{}",
            out[0]
        );
        // `cmd /c` keeps its flag; a file about to be made is a path too.
        assert_eq!(out[1], "/c");
        assert!(out[2].ends_with(r"\new.txt"));
        assert_eq!(&out[3..], ["plain.txt", "-n"]);
        assert!(is_windows_program(std::path::Path::new(
            "/mnt/c/Windows/notepad.exe"
        )));
        assert!(is_windows_program(std::path::Path::new(
            "/home/me/tool.EXE"
        )));
        assert!(!is_windows_program(std::path::Path::new("/usr/bin/ls")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn drive_and_distro_paths() {
        assert_eq!(
            to_linux(r"C:\Users\me\x.txt", "Ubuntu").as_deref(),
            Some("/mnt/c/Users/me/x.txt")
        );
        assert_eq!(
            to_linux("d:/data", "Ubuntu").as_deref(),
            Some("/mnt/d/data")
        );
        assert_eq!(to_linux(r"C:\", "Ubuntu").as_deref(), Some("/mnt/c/"));
        assert_eq!(
            to_linux(r"\\wsl.localhost\Ubuntu\home\me", "Ubuntu").as_deref(),
            Some("/home/me")
        );
        assert_eq!(to_linux(r"\\wsl$\Debian\home", "Ubuntu"), None);
        assert_eq!(to_linux("C:", "Ubuntu"), None);
        assert_eq!(to_linux("a:b", "Ubuntu"), None);
        assert_eq!(to_linux("/home/me", "Ubuntu"), None);
    }

    #[test]
    fn pasted_paths_in_a_line() {
        let convert = |line: &str| convert_line(line, "Ubuntu");
        assert_eq!(
            convert(r"cd C:\Users\me").as_deref(),
            Some("cd /mnt/c/Users/me")
        );
        assert_eq!(
            convert(r#"cat "C:\Program Files\app\log.txt" | less"#).as_deref(),
            Some("cat '/mnt/c/Program Files/app/log.txt' | less")
        );
        assert_eq!(
            convert(r"cp 'D:\a.txt' .").as_deref(),
            Some("cp /mnt/d/a.txt .")
        );
        assert_eq!(convert(r"explorer.exe C:\Users"), None);
        assert_eq!(convert("ls -la /tmp"), None);
        assert_eq!(convert(r#"echo "x"C:\y"#), None);
    }

    #[test]
    fn words_step_over_multi_byte_blanks() {
        for blank in ['\u{a0}', '\u{3000}'] {
            // No path to convert, and no panic inside the blank.
            assert!(
                words(&format!("ls{blank}foo"))
                    .iter()
                    .all(|w| w.text != "ls")
            );
            assert_eq!(
                words(&format!("{blank} x")).last().map(|w| w.text.as_str()),
                Some("x")
            );
        }
    }
}
