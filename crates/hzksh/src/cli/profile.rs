//! `hzksh profile [--all]`: how long each plugin, rc file and prompt segment
//! takes, slowest first, to find what makes the shell slow.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hzksh_api::Plugin;

use crate::ShellError;
use crate::config::config_dir;
use crate::prompt::{PromptConfig, SEGMENT_BUDGET, profile_segments};
use crate::rc::source_file;
use crate::shell::{Shell, Vars};

const USAGE: &str = "usage: hzksh profile [--all]
  times plugins, rc files and prompt segments in the current directory
  --all   list every plugin, not only the slowest";

/// Plugins listed without `--all`.
const TOP_PLUGINS: usize = 8;
/// A plugin slower than this to load is marked.
const SLOW_PLUGIN: Duration = Duration::from_millis(1);
/// Width of the name column.
const NAME_WIDTH: usize = 30;
/// Where long notes wrap.
const WRAP_WIDTH: usize = 76;

struct Painter {
    color: bool,
}

impl Painter {
    fn paint(&self, sgr: &str, text: &str) -> String {
        match self.color {
            true => format!("\x1b[{sgr}m{text}\x1b[0m"),
            false => text.to_owned(),
        }
    }

    /// `name ........ 1.23 ms`, the time right-aligned in one column; slow
    /// rows in yellow with a note.
    fn row(&self, indent: usize, name: &str, time: Duration, slow: Option<&str>) -> String {
        let width = NAME_WIDTH.saturating_sub(indent);
        let time = format!("{:>8}", millis(time));
        let line = format!("{:indent$}{name:<width$} {time}", "");
        match slow {
            Some(note) => format!("{}  {}", self.paint("33", &line), self.paint("2", note)),
            None => line,
        }
    }

    fn heading(&self, name: &str, time: Duration) -> String {
        self.paint("1", &format!("{name:<NAME_WIDTH$} {:>8}", millis(time)))
    }
}

/// Splits `text` on spaces into lines of at most `width` chars (a longer
/// word gets a line of its own).
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split(' ') {
        match lines.last_mut() {
            Some(line) if line.len() + 1 + word.len() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_owned()),
        }
    }
    lines
}

fn millis(time: Duration) -> String {
    format!("{:.2} ms", time.as_secs_f64() * 1000.0)
}

/// `/home/me/x` as `~/x`.
fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub fn run(args: &[String], compiled: &[Box<dyn Plugin>]) -> Result<(), ShellError> {
    let all = match args.first().map(String::as_str) {
        None => false,
        Some("--all") => true,
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some(other) => {
            return Err(ShellError::new(
                "USAGE",
                format!("hzksh profile: unknown option {other}\n{USAGE}"),
            ));
        }
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| "/".into());
    let mut shell = Shell::new(Vars::from_env(), cwd);
    crate::builtins::install(&mut shell);
    shell.vars.set("HZKSH_VERSION", env!("CARGO_PKG_VERSION"));
    let home = shell.var("HOME").map(PathBuf::from);
    let painter = Painter {
        color: std::io::stdout().is_terminal() && crate::error::no_color_unset(),
    };

    let started = Instant::now();
    let mut plugins = match config_dir(&|name| shell.var(name)) {
        Some(dir) => crate::startup::load_plugins(&mut shell, compiled, &dir.join("config.toml")),
        None => Vec::new(),
    };
    let plugins_total = started.elapsed();
    // The rc files print what they print; their time is what matters here.
    let rc: Vec<(String, Duration)> = [
        Some(PathBuf::from("/etc/hzkshrc")),
        home.as_ref().map(|h| h.join(".hzkshrc")),
    ]
    .into_iter()
    .flatten()
    .filter(|path| path.exists())
    .map(|path| {
        let started = Instant::now();
        let _ = source_file(&mut shell, &path);
        (tilde(&path, home.as_deref()), started.elapsed())
    })
    .collect();
    let rc_total: Duration = rc.iter().map(|(_, time)| *time).sum();

    let config = PromptConfig::from_config(&shell.config);
    let (indexing, mut segments) = profile_segments(&shell, &config);

    let mut out = Vec::new();
    out.push(painter.heading("startup", plugins_total + rc_total));
    out.push(painter.row(
        2,
        &format!("plugins ({})", plugins.len()),
        plugins_total,
        None,
    ));
    plugins.sort_by_key(|plugin| std::cmp::Reverse(plugin.1));
    let shown = if all {
        plugins.len()
    } else {
        TOP_PLUGINS.min(plugins.len())
    };
    for (name, time) in &plugins[..shown] {
        let slow = (*time > SLOW_PLUGIN).then_some("slow to load");
        out.push(painter.row(4, name, *time, slow));
    }
    // Sorted slowest first: the first one left out bounds the rest.
    if let Some((_, slowest_hidden)) = plugins.get(shown) {
        out.push(painter.paint(
            "2",
            &format!(
                "    {} more, {} or less each (--all lists them)",
                plugins.len() - shown,
                millis(*slowest_hidden)
            ),
        ));
    }
    match rc.is_empty() {
        true => out.push(painter.paint("2", "  no rc file")),
        false => {
            for (name, time) in &rc {
                out.push(painter.row(2, name, *time, None));
            }
        }
    }

    out.push(String::new());
    segments.sort_by_key(|segment| std::cmp::Reverse(segment.elapsed));
    let (applying, idle): (Vec<_>, Vec<_>) = segments.into_iter().partition(|s| s.applies);
    // A segment shown only for some commands does not slow every prompt.
    let slowest = applying
        .iter()
        .filter(|s| s.on_command.is_empty())
        .map(|s| s.elapsed)
        .max()
        .unwrap_or(Duration::ZERO);
    out.push(painter.heading("prompt", indexing + slowest));
    out.push(painter.paint(
        "2",
        &format!(
            "  in {}; segments run in parallel, the slowest sets the time",
            tilde(&shell.cwd, home.as_deref())
        ),
    ));
    out.push(painter.row(2, "directory index", indexing, None));
    for segment in &applying {
        if let Some(command) = segment.on_command.first() {
            let line = painter.row(2, segment.name, segment.elapsed, None);
            let note = format!("only while {command}… is typed");
            out.push(format!("{line}  {}", painter.paint("2", &note)));
            continue;
        }
        let slow = (segment.elapsed > SEGMENT_BUDGET).then_some("over the budget: drawn late");
        out.push(painter.row(2, segment.name, segment.elapsed, slow));
    }
    if !idle.is_empty() {
        let names: Vec<&str> = idle.iter().map(|s| s.name).collect();
        let text = format!("not shown here: {}", names.join(", "));
        for line in wrap(&text, WRAP_WIDTH) {
            out.push(painter.paint("2", &format!("  {line}")));
        }
    }
    println!("{}", out.join("\n"));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_on_spaces() {
        assert_eq!(wrap("aa bb cc dd", 5), ["aa bb", "cc dd"]);
        assert_eq!(wrap("a longword b", 4), ["a", "longword", "b"]);
    }

    #[test]
    fn paths_under_home_use_a_tilde() {
        let home = Path::new("/home/me");
        assert_eq!(tilde(Path::new("/home/me/x"), Some(home)), "~/x");
        assert_eq!(tilde(home, Some(home)), "~");
        assert_eq!(tilde(Path::new("/etc/hzkshrc"), Some(home)), "/etc/hzkshrc");
    }
}
