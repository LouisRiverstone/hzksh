//! `hzksh clean`: what builds up on the disk and how much each thing
//! takes, biggest first, with the command that frees it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::ShellError;
use crate::clean::{Found, Group, Item, Scan, Windows};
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
fn paths(config: &Config, key: &str, home: &Path) -> Vec<PathBuf> {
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
    for arg in args {
        match arg.as_str() {
            "--dry-run" => {}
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
        home: home.clone(),
        roots,
    };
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
    Ok(())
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
    use crate::clean::Action;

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
    }
}
