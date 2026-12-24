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
    let file = data.map(|dir| dir.join("hzksh/windows-language"));
    if !refresh
        && let Some(text) = file
            .as_ref()
            .and_then(|file| std::fs::read_to_string(file).ok())
    {
        return Some(text.trim().to_owned()).filter(|text| !text.is_empty());
    }
    let language = windows_language()?;
    if let Some(file) = file {
        let _ = file.parent().map(std::fs::create_dir_all);
        let _ = std::fs::write(file, &language);
    }
    Some(language)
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

/// The port a `netstat -ano` line listens on, with the pid holding it:
/// `  TCP  0.0.0.0:3000  0.0.0.0:0  LISTENING  4242`.
fn listener(line: &str) -> Option<(u16, u32)> {
    let fields: Vec<&str> = line.split_whitespace().collect();
    let (local, pid) = match fields.as_slice() {
        ["TCP", local, _, "LISTENING", pid] => (*local, *pid),
        ["UDP", local, _, pid] => (*local, *pid),
        _ => return None,
    };
    let port = local.rsplit(':').next()?.parse().ok()?;
    Some((port, pid.parse().ok()?))
}

/// A `tasklist /FO CSV /NH` line's program name: `"node.exe","4242",...`.
fn task_name(line: &str) -> Option<String> {
    let name = line.split("\",\"").next()?.trim_start_matches('"');
    (!name.is_empty() && !name.starts_with("INFO:")).then(|| name.to_owned())
}

/// Windows programs listening on `port`, by pid and name. WSL's own
/// forwarder (`wslrelay.exe`) is left out: it stands for a Linux process.
pub fn windows_listeners(port: u16) -> Vec<(u32, String)> {
    let Ok(output) = system_program("netstat.exe").arg("-ano").output() else {
        return Vec::new();
    };
    let mut pids: Vec<u32> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(listener)
        .filter(|(on, pid)| *on == port && *pid != 0)
        .map(|(_, pid)| pid)
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids.into_iter()
        .filter_map(|pid| {
            let output = system_program("tasklist.exe")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
                .output()
                .ok()?;
            let name = String::from_utf8_lossy(&output.stdout)
                .lines()
                .find_map(task_name)?;
            (name != "wslrelay.exe").then_some((pid, name))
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
                    .map_or(bytes.len(), |offset| start + offset.max(1));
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
    fn windows_tables_and_ini_files_read_right() {
        assert_eq!(
            listener("  TCP    0.0.0.0:3000           0.0.0.0:0              LISTENING       4242"),
            Some((3000, 4242))
        );
        assert_eq!(
            listener("  TCP    [::]:8080              [::]:0                 LISTENING       17"),
            Some((8080, 17))
        );
        assert_eq!(
            listener("  TCP    127.0.0.1:3000         127.0.0.1:50000        ESTABLISHED     4242"),
            None
        );
        assert_eq!(
            listener("  UDP    0.0.0.0:5353           *:*                                    900"),
            Some((5353, 900))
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
        let dir = std::env::temp_dir().join(format!("hzksh-wsl-args-{}", std::process::id()));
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
}
