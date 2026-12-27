//! Internal errors (panics) written down where the user can find them:
//! one file per error under `$XDG_STATE_HOME/hzksh/crash`, with the
//! version, the platform, where it broke, the command that was running
//! (left out when it looks like it holds a secret) and the backtrace.
//! Nothing is sent anywhere; `hzksh bug-report` turns the latest one into
//! the text of an issue for the user to paste.

use std::cell::Cell;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How many reports are kept; older ones are removed.
const KEEP: usize = 20;

/// Stands in for a command that looks like it holds a secret.
const HIDDEN: &str = "(left out: it looks like it holds a secret)";

/// The command line running, and the patterns that tell whether it holds
/// a secret: they are only matched when a report is written, so a script
/// does not compile them for every command.
static LAST_LINE: Mutex<Option<(String, crate::secrets::Secrets)>> = Mutex::new(None);

thread_local! {
    /// Inside a plugin call: its panic is reported by the plugin host, so
    /// the hook only writes the file.
    static QUIET: Cell<usize> = const { Cell::new(0) };
}

/// Remembers the command line about to run, for a report. A line that
/// matches one of `secrets` is replaced by a note in the report.
pub fn note_line(line: &str, secrets: &crate::secrets::Secrets) {
    let Ok(mut last) = LAST_LINE.lock() else {
        return;
    };
    match last.as_mut() {
        Some((text, kept)) => {
            text.clear();
            text.push_str(line);
            // A clone of the compiled patterns: reference counts only.
            kept.clone_from(secrets);
        }
        None => *last = Some((line.to_owned(), secrets.clone())),
    }
}

/// The line to put in a report: the last one, or a note when it looks
/// like it holds a secret.
fn reported_line() -> String {
    let Ok(last) = LAST_LINE.lock() else {
        return String::new();
    };
    match last.as_ref() {
        Some((line, secrets)) if secrets.found_in(line) => HIDDEN.to_owned(),
        Some((line, _)) => line.clone(),
        None => String::new(),
    }
}

/// Runs `call` with the panic message left to the caller (the plugin
/// host prints its own); the report file is still written.
pub fn quietly<T>(call: impl FnOnce() -> T) -> T {
    QUIET.with(|depth| depth.set(depth.get() + 1));
    let out = call();
    QUIET.with(|depth| depth.set(depth.get().saturating_sub(1)));
    out
}

/// Where the reports go.
pub fn dir(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = vars("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| vars("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("hzksh/crash"))
}

/// The text of one report.
pub fn report(message: &str, place: &str, command: &str, backtrace: &str) -> String {
    format!(
        "hzksh {version} internal error\n\
         when:     {when}\n\
         platform: {os} {arch}\n\
         where:    {place}\n\
         message:  {message}\n\
         command:  {command}\n\
         \n\
         backtrace:\n{backtrace}\n",
        version = env!("CARGO_PKG_VERSION"),
        when = jiff::Zoned::now().strftime("%Y-%m-%d %H:%M:%S %z"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
        command = match command {
            "" => "(none: not at a command)",
            text => text,
        },
    )
}

/// Writes `text` as a new report in `dir` and keeps only the newest
/// [`KEEP`]. Returns the file.
pub fn save(dir: &Path, text: &str) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    // UTC: local names go back in time when daylight saving ends.
    let stamp = jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H-%M-%SZ")
        .to_string();
    // A counter after the date keeps the names in the order of time, even
    // for several errors in the same second: one past the highest so far
    // (a pruned name is not taken again).
    let next = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let counter = name
                .strip_prefix(&format!("{stamp}-"))?
                .strip_suffix(".txt")?;
            counter.parse::<u32>().ok()
        })
        .max()
        .map_or(0, |highest| highest + 1);
    // Another shell may take the name first: then the one after it.
    let (file, mut open) = (next..next.saturating_add(100)).find_map(|n| {
        let file = dir.join(format!("{stamp}-{n:02}.txt"));
        let open = std::fs::File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&file);
        match open {
            Ok(open) => Some(Some((file, open))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
            Err(_) => Some(None),
        }
    })??;
    open.write_all(text.as_bytes()).ok()?;
    let old = recent(dir);
    for (stale, _) in old.iter().skip(KEEP) {
        let _ = std::fs::remove_file(stale);
    }
    Some(file)
}

/// The reports in `dir`, newest first, each with its first line.
pub fn recent(dir: &Path) -> Vec<(PathBuf, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let written = entry.metadata().and_then(|m| m.modified()).ok()?;
            Some((written, entry.path()))
        })
        .filter(|(_, path)| path.extension().is_some_and(|ext| ext == "txt"))
        .collect();
    // By when they were written; the names settle a tie.
    files.sort_by(|a, b| b.cmp(a));
    let files = files.into_iter().map(|(_, file)| file);
    files
        .map(|file| {
            let first = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| {
                    text.lines()
                        .find_map(|line| line.strip_prefix("message:  ").map(str::to_owned))
                })
                .unwrap_or_default();
            (file, first)
        })
        .collect()
}

/// The panic's message.
fn message(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".to_owned())
}

/// Replaces the default panic message: the report goes to a file, and the
/// terminal gets one line saying where.
pub fn install_hook() {
    std::panic::set_hook(Box::new(|info| {
        let place = info
            .location()
            .map(|at| format!("{}:{}", at.file(), at.line()))
            .unwrap_or_default();
        let message = message(info);
        let command = reported_line();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let text = report(&message, &place, &command, &backtrace);
        let file = dir(&|name| std::env::var(name).ok()).and_then(|dir| save(&dir, &text));
        if QUIET.with(Cell::get) > 0 {
            return;
        }
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let saved = match &file {
            Some(file) => format!(
                "\n  report in {}; `hzksh bug-report` turns it into an issue",
                crate::config_check::tilde(file, home.as_deref())
            ),
            None => String::new(),
        };
        eprintln!("hzksh: internal error: {message} ({place}){saved}");
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_saved_newest_first_and_pruned() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-crash-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        for n in 0..(KEEP + 3) {
            let text = report(&format!("boom {n}"), "a.rs:1", "echo hi", "frames");
            assert!(save(&dir, &text).is_some());
        }
        let found = recent(&dir);
        assert_eq!(found.len(), KEEP);
        assert_eq!(found[0].1, format!("boom {}", KEEP + 2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_secret_command_is_left_out() {
        let secrets = crate::secrets::Secrets::default();
        note_line(
            "export GITHUB_TOKEN=ghp_0123456789abcdefghijklmnopqrstuvwxyz",
            &secrets,
        );
        assert_eq!(reported_line(), HIDDEN);
        note_line("ls", &secrets);
        assert_eq!(reported_line(), "ls");
        let text = report("m", "p", "", "b");
        assert!(text.contains("command:  (none: not at a command)"));
        assert!(text.starts_with(&format!(
            "hzksh {} internal error",
            env!("CARGO_PKG_VERSION")
        )));
    }

    #[test]
    fn reports_are_private_named_in_utc_and_pruned_by_age() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-crash-old-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A name that sorts last, written long ago.
        let old = dir.join("9999-01-01T00-00-00-00.txt");
        std::fs::write(&old, "message:  old\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        let mut last = PathBuf::new();
        for _ in 0..KEEP {
            last = save(&dir, "message:  new\n").unwrap();
        }
        assert!(!old.exists(), "the oldest goes first, whatever its name");
        let mode = std::fs::metadata(&last).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let name = last.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.contains("Z-"), "{name}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
