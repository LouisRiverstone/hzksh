//! `hzksh clean`: what builds up on the disk and how much each thing
//! takes, biggest first, with the command that frees it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::ShellError;
use crate::clean::{Action, Found, Group, Item, Scan, Windows};
use crate::config::Config;
use crate::i18n::tr;
use crate::procs::human_bytes;

/// A tool asked for its numbers gets this long.
const TOOL_LIMIT: Duration = Duration::from_secs(10);

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// `~/x` → `HOME/x`.
fn expand(text: &str, home: &Path) -> PathBuf {
    match text.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if text == "~" => home.to_owned(),
        None => PathBuf::from(text),
    }
}

/// `[clean] KEY` as paths.
pub(crate) fn paths(config: &Config, key: &str, home: &Path) -> Vec<PathBuf> {
    config
        .section("clean")
        .and_then(|table| table.get(key))
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(|text| expand(text, home))
        .collect()
}

fn windows() -> Option<Windows> {
    let distro = crate::wsl::distro(&var)?;
    let data = hzksh_api::paths::data_home(&var).map(|dir| dir.join("hzksh"));
    let used = nix::sys::statvfs::statvfs("/").map_or(0, |stat| {
        let block = stat.fragment_size();
        (stat.blocks() - stat.blocks_free()) * block
    });
    // Counted by Windows: through /mnt/c it takes minutes.
    let temp_bytes = crate::clean::output_within(
        &[
            "powershell.exe",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$s=0; Get-ChildItem -LiteralPath $env:TEMP -Recurse -Force -File -ErrorAction SilentlyContinue | ForEach-Object { $s += $_.Length }; $s",
        ],
        Duration::from_secs(60),
    )
    .and_then(|text| text.trim().parse().ok());
    Some(Windows {
        temp_bytes,
        disks: crate::wsl::all_disks(&distro),
        local_app_data: crate::wsl::local_app_data(data.as_deref()),
        distro,
        used,
    })
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    let mut roots = Vec::new();
    let mut dry_run = false;
    // From `[clean] remind`, in the background: only the total is kept.
    let mut remember = false;
    for arg in args {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--remember" => remember = true,
            flag if flag.starts_with('-') => {
                let usage = super::USAGES
                    .iter()
                    .find(|(name, _)| *name == "clean")
                    .map_or("", |(_, usage)| usage);
                return Err(ShellError::new("USAGE", usage));
            }
            dir => roots.push(PathBuf::from(dir)),
        }
    }
    let home = var("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| ShellError::new("CONFIG_INVALID", "HOME is not set"))?;
    let config = crate::config::config_dir(&var)
        .map(|dir| Config::load(&dir.join("config.toml")).0)
        .unwrap_or_default();
    if roots.is_empty() {
        roots = paths(&config, "roots", &home);
    }
    if roots.is_empty() {
        roots.push(home.clone());
    }
    let path = var("PATH").unwrap_or_default();
    let has = |program: &str| crate::clean::on_path(program, &path);
    let output = |words: &[&str]| crate::clean::output_within(words, TOOL_LIMIT);
    let ignored = |path: &Path| crate::clean::git_ignores(path);
    let scan = Scan {
        keep: paths(&config, "keep", &home),
        cwd: std::env::current_dir().unwrap_or_else(|_| home.clone()),
        now: SystemTime::now(),
        var: &var,
        has: &has,
        output: &output,
        ignored: &ignored,
        windows: windows(),
        root: PathBuf::from("/"),
        home: home.clone(),
        roots,
    };
    // Besides HOME, only Windows' %TEMP% may be emptied.
    let allowed: Vec<PathBuf> = scan
        .windows
        .iter()
        .filter_map(|windows| windows.local_app_data.as_ref().map(|dir| dir.join("Temp")))
        .collect();
    let cwd = scan.cwd.clone();
    if remember {
        let file = crate::clean::memory_file(&var);
        let found = scan.run();
        if let Some(file) = file {
            let mut memory = crate::clean::Memory::read(&file);
            memory.scanned = now_seconds();
            memory.bytes = found
                .items
                .iter()
                .filter(|item| item.freeable())
                .map(|item| item.bytes)
                .sum();
            memory.write(&file);
        }
        return Ok(());
    }
    let interactive = std::io::IsTerminal::is_terminal(&std::io::stderr());
    if interactive {
        eprint!("{}", tr("measuring… (folders, caches, Docker)"));
    }
    let started = std::time::Instant::now();
    let found = scan.run();
    if interactive {
        eprint!("\r\x1b[2K");
    }
    print!("{}", report(&found, &home, started.elapsed()));
    let freeable: Vec<&Item> = found.items.iter().filter(|item| item.freeable()).collect();
    let can_pick = interactive && std::io::IsTerminal::is_terminal(&std::io::stdin());
    if freeable.is_empty() || dry_run {
        return Ok(());
    }
    if !can_pick {
        println!(
            "{}",
            tr("in a terminal, `hzksh clean` lets you pick what to free")
        );
        return Ok(());
    }
    let Some(chosen) = pick(&freeable, &home, &cwd) else {
        println!("{}", tr("nothing was removed"));
        return Ok(());
    };
    if !confirm(&chosen, &home) {
        println!("{}", tr("nothing was removed"));
        return Ok(());
    }
    let trash = crate::builtins::trash::dir_for(&var);
    let mut freed = 0;
    let mut trashed = 0;
    for item in &chosen {
        match free(item, &home, &allowed, trash.as_deref()) {
            Ok(()) => {
                println!("✓ {}", tr(&item.what));
                match item.action {
                    Action::Trash(_) => trashed += item.bytes,
                    _ => freed += item.bytes,
                }
            }
            Err(why) => println!("✗ {}: {}", tr(&item.what), tr(&why)),
        }
    }
    if freed > 0 {
        println!("{}", tr(&format!("about {} freed", human_bytes(freed))));
    }
    if trashed > 0 {
        println!(
            "{}",
            tr(&format!(
                "{} moved to the trash: `trash empty` frees it, `trash restore NAME` puts one back",
                human_bytes(trashed)
            ))
        );
    }
    Ok(())
}

fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// At the start of an interactive session, with `[clean] remind` set: the
/// line about what the last measure found, once, and a new measure in the
/// background (at the lowest priority) when the last one is older than the
/// period.
pub fn remind(config: &Config, var: &dyn Fn(&str) -> Option<String>) {
    let Some(period) = config
        .section("clean")
        .and_then(|table| table.get("remind"))
        .and_then(toml::Value::as_str)
        .and_then(crate::clean::period)
    else {
        return;
    };
    let Some(file) = crate::clean::memory_file(var) else {
        return;
    };
    let mut memory = crate::clean::Memory::read(&file);
    let now = now_seconds();
    if let Some(bytes) = memory.to_show() {
        let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
        let text = format!(
            "{} can be freed: `hzksh clean` lists it",
            human_bytes(bytes)
        );
        let line = tr(&text);
        eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &line));
        memory.shown = now;
        memory.write(&file);
    }
    if !memory.due(now, period) {
        return;
    }
    let Ok(binary) = std::env::current_exe() else {
        return;
    };
    memory.started = now;
    memory.write(&file);
    // sh leaves at once; the measure runs on, owned by init, so the
    // session never waits on it nor sees it among its jobs.
    let _ = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "{ if command -v nice >/dev/null; then exec nice -n 19 \"$0\" clean --remember; else exec \"$0\" clean --remember; fi; } </dev/null >/dev/null 2>&1 &",
        ])
        .arg(binary)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// The picker over what can be freed: Tab marks, nothing marked at first.
fn pick<'a>(items: &[&'a Item], home: &Path, cwd: &Path) -> Option<Vec<&'a Item>> {
    let values: Vec<String> = items
        .iter()
        .map(|item| format!("{:>9}  {}", human_bytes(item.bytes), line(item)))
        .collect();
    let pick = hzksh_api::Pick {
        title: tr("Tab marks what to free, Enter goes on").into_owned(),
        query: String::new(),
        items: items
            .iter()
            .zip(&values)
            .map(|(item, value)| hzksh_api::PickItem {
                value: value.clone(),
                detail: item.command(home),
                tags: 0,
            })
            .collect(),
        multi: true,
        preview: false,
        filters: Vec::new(),
        removable: false,
    };
    let chosen = crate::picker::run(pick, cwd)?;
    let picked: Vec<&Item> = items
        .iter()
        .zip(&values)
        .filter(|(_, value)| chosen.contains(value))
        .map(|(item, _)| *item)
        .collect();
    (!picked.is_empty()).then_some(picked)
}

/// Shows what will run and asks; only a yes goes on.
fn confirm(chosen: &[&Item], home: &Path) -> bool {
    use std::io::Write;
    println!("\n{}", tr("this will run:"));
    for item in chosen {
        println!("{:>10}  {}", human_bytes(item.bytes), item.command(home));
    }
    if chosen.iter().any(|item| item.current) {
        println!("{}", tr("this includes the project you are in"));
    }
    if chosen
        .iter()
        .any(|item| matches!(item.action, Action::Root(_)))
    {
        println!("{}", tr("the lines with sudo ask for your password"));
    }
    let total: u64 = chosen.iter().map(|item| item.bytes).sum();
    print!(
        "{} ",
        tr(&format!(
            "free {} with these {} commands? [y/N]",
            human_bytes(total),
            chosen.len()
        ))
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    yes(&answer)
}

/// `y`, `yes`, and the first letter of yes in the shell's languages
/// (`s` for sim/sí, `o` for oui, `j` for ja).
pub(crate) fn yes(answer: &str) -> bool {
    matches!(
        answer.trim().chars().next().map(|c| c.to_ascii_lowercase()),
        Some('y' | 's' | 'o' | 'j')
    )
}

/// Removing `path` is allowed: below HOME (never HOME itself) or in one
/// of `allowed`, and written without `..`.
pub(crate) fn safe(path: &Path, home: &Path, allowed: &[PathBuf]) -> bool {
    let plain = path.is_absolute()
        && path
            .components()
            .all(|part| !matches!(part, std::path::Component::ParentDir));
    let under_home = path.starts_with(home) && path != home;
    plain && (under_home || allowed.iter().any(|dir| path.starts_with(dir)))
}

/// Does what frees `item`.
fn free(item: &Item, home: &Path, allowed: &[PathBuf], trash: Option<&Path>) -> Result<(), String> {
    let refuse =
        |path: &Path| format!("{} is outside your home folder: left alone", path.display());
    match &item.action {
        Action::Trash(path) => {
            if !safe(path, home, allowed) {
                return Err(refuse(path));
            }
            let trash = trash.ok_or("there is no trash folder")?;
            crate::builtins::trash::move_to(trash, path).map(|_| ())
        }
        Action::Empty(dir) => {
            if !safe(dir, home, allowed) {
                return Err(refuse(dir));
            }
            let entries = std::fs::read_dir(dir).map_err(|error| error.to_string())?;
            let failed = entries
                .flatten()
                .filter(|entry| remove(&entry.path()).is_err())
                .count();
            match failed {
                0 => Ok(()),
                count => Err(format!("{count} entries could not be removed")),
            }
        }
        Action::Remove(paths) => {
            if let Some(path) = paths.iter().find(|path| !safe(path, home, allowed)) {
                return Err(refuse(path));
            }
            let failed = paths.iter().filter(|path| remove(path).is_err()).count();
            match failed {
                0 => Ok(()),
                count => Err(format!("{count} entries could not be removed")),
            }
        }
        Action::Run(words) => run_command(words),
        Action::Root(words) => {
            let mut words = words.clone();
            if let Some(program) =
                super::default_shell::elevator().map_err(|error| error.message)?
            {
                words.insert(0, program.to_owned());
            }
            run_command(&words)
        }
        Action::Advice(_) => Ok(()),
    }
}

/// A file, a link or a folder with what is inside.
fn remove(path: &Path) -> std::io::Result<()> {
    match path.symlink_metadata()?.is_dir() {
        true => std::fs::remove_dir_all(path),
        false => std::fs::remove_file(path),
    }
}

fn run_command(words: &[String]) -> Result<(), String> {
    let (program, args) = words.split_first().ok_or("no command")?;
    let status = std::process::Command::new(program)
        .args(args)
        .status()
        .map_err(|error| format!("{program}: {error}"))?;
    match status.success() {
        true => Ok(()),
        false => Err(format!("{} failed ({status})", words.join(" "))),
    }
}

/// The list, grouped, with the total that can be freed.
pub fn report(found: &Found, home: &Path, took: Duration) -> String {
    let mut out = String::new();
    if found.items.is_empty() {
        let _ = writeln!(out, "{}", tr("nothing big to free"));
    }
    let mut group = None;
    for item in &found.items {
        if group != Some(item.group) {
            group = Some(item.group);
            let total: u64 = found
                .items
                .iter()
                .filter(|other| other.group == item.group)
                .map(|other| other.bytes)
                .sum();
            let _ = writeln!(out, "\n{}  {}", tr(item.group.title()), human_bytes(total));
        }
        let _ = writeln!(out, "{:>10}  {}", human_bytes(item.bytes), line(item));
        // A command stays as typed; the steps for a disk are prose.
        let command = match item.freeable() {
            true => item.command(home),
            false => tr(&item.command(home)).into_owned(),
        };
        let _ = writeln!(out, "{:>10}  {}", "", command);
    }
    for hint in &found.hints {
        let _ = writeln!(out, "\n{}", tr(hint));
    }
    let freeable: u64 = found
        .items
        .iter()
        .filter(|item| item.freeable())
        .map(|item| item.bytes)
        .sum();
    let _ = writeln!(
        out,
        "\n{}",
        tr(&format!(
            "{} can be freed; nothing was removed (measured in {:.1} s)",
            human_bytes(freeable),
            took.as_secs_f64()
        ))
    );
    if found.kept > 0 {
        let _ = writeln!(
            out,
            "{}",
            tr(&format!("{} left out by [clean] keep", found.kept))
        );
    }
    out
}

/// What an item is, with how long its project rested and its note.
fn line(item: &Item) -> String {
    let mut text = tr(&item.what).into_owned();
    if item.group == Group::Build
        && let Some(days) = item.idle_days.filter(|days| *days >= 7)
    {
        let _ = write!(text, "  · {}", tr(&format!("untouched for {days} days")));
    }
    if item.current {
        let _ = write!(text, "  · {}", tr("the project you are in"));
    }
    if let Some(note) = &item.note {
        let _ = write!(text, "  · {}", tr(note));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_under_home_or_windows_temp_are_removed() {
        let home = Path::new("/home/me");
        let temp = vec![PathBuf::from("/mnt/c/Users/me/AppData/Local/Temp")];
        assert!(safe(Path::new("/home/me/p/target"), home, &temp));
        assert!(safe(
            Path::new("/mnt/c/Users/me/AppData/Local/Temp"),
            home,
            &temp
        ));
        assert!(!safe(home, home, &temp));
        assert!(!safe(Path::new("/home/me/../other"), home, &temp));
        assert!(!safe(Path::new("/home/meow/x"), home, &temp));
        assert!(!safe(Path::new("/var/cache/apt"), home, &temp));
        assert!(!safe(Path::new("relative/x"), home, &temp));
    }

    #[test]
    fn freeing_trashes_project_folders_and_empties_caches() {
        let home = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-free-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&home);
        let target = home.join("p/target");
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(target.join("debug/x"), "x").unwrap();
        std::fs::write(home.join("p/Cargo.toml"), "x").unwrap();
        let cache = home.join(".npm/_cacache");
        std::fs::create_dir_all(cache.join("index")).unwrap();
        std::fs::write(cache.join("a"), "x").unwrap();
        let trash = home.join(".local/share/Trash");
        let item = |action| Item {
            group: Group::Cache,
            what: String::new(),
            bytes: 1,
            idle_days: None,
            action,
            note: None,
            current: false,
        };
        free(
            &item(Action::Trash(target.clone())),
            &home,
            &[],
            Some(&trash),
        )
        .unwrap();
        assert!(!target.exists());
        assert!(trash.join("files/target/debug/x").exists());
        assert!(home.join("p/Cargo.toml").exists(), "the project stays");
        free(
            &item(Action::Empty(cache.clone())),
            &home,
            &[],
            Some(&trash),
        )
        .unwrap();
        assert!(cache.is_dir());
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
        let outside = item(Action::Remove(vec![PathBuf::from("/etc/hostname")]));
        assert!(
            free(&outside, &home, &[], Some(&trash))
                .unwrap_err()
                .contains("outside your home")
        );
        assert!(Path::new("/etc/hostname").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn yes_is_understood_in_the_shell_languages() {
        for answer in ["y\n", "Yes", "s", "sim", "sí", "oui", "ja"] {
            assert!(yes(answer), "{answer}");
        }
        for answer in ["", "\n", "n", "não", "nein"] {
            assert!(!yes(answer), "{answer}");
        }
    }

    #[test]
    fn the_report_groups_and_totals_what_can_be_freed() {
        let home = Path::new("/home/me");
        let item = |group, what: &str, bytes, action| Item {
            group,
            what: what.to_owned(),
            bytes,
            idle_days: (group == Group::Build).then_some(120),
            action,
            note: None,
            current: false,
        };
        let found = Found {
            items: vec![
                item(
                    Group::Build,
                    "~/a/target",
                    3 << 30,
                    Action::Trash(home.join("a/target")),
                ),
                item(
                    Group::Cache,
                    "npm cache",
                    1 << 30,
                    Action::Run(vec![
                        "npm".into(),
                        "cache".into(),
                        "clean".into(),
                        "--force".into(),
                    ]),
                ),
                item(
                    Group::Disk,
                    "Docker Desktop's disk",
                    60 << 30,
                    Action::Advice("compact it".into()),
                ),
            ],
            kept: 2,
            hints: vec!["a hint".to_owned()],
        };
        let text = report(&found, home, Duration::from_millis(1500));
        assert!(text.contains("build folders of projects  3.0 GB"), "{text}");
        assert!(
            text.contains("~/a/target  · untouched for 120 days"),
            "{text}"
        );
        assert!(text.contains("trash ~/a/target"), "{text}");
        assert!(text.contains("npm cache clean --force"), "{text}");
        // The disk is shown but not counted: only its steps free it.
        assert!(
            text.contains("4.0 GB can be freed; nothing was removed (measured in 1.5 s)"),
            "{text}"
        );
        assert!(text.contains("2 left out by [clean] keep"), "{text}");
        assert!(text.contains("\na hint\n"), "{text}");
    }
}
