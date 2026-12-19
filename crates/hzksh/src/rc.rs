//! Startup files: `source`, `~/.hzkshrc`, and the first-run templates.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::config::DEFAULT_CONFIG;
use crate::exec::redirect::{StdIo, Streams};
use crate::exec::run_program;
use crate::parse::lexer::PARSE_INCOMPLETE;
use crate::parse::parse;
use crate::shell::{Flow, Shell};

pub const RC_LINE_FAILED: &str = "RC_LINE_FAILED";
pub const SOURCE_NOT_FOUND: &str = "SOURCE_NOT_FOUND";
pub const DEFAULT_RC: &str = include_str!("../assets/hzkshrc.default");

/// Runs a script's text. Commands spanning lines (open quotes, trailing
/// `|`, blocks) are collected first. A broken command is reported with its
/// line number and the rest still runs.
pub fn run_script(shell: &mut Shell, name: &str, text: &str, base: &Streams) -> i32 {
    let mut pending = String::new();
    let mut start_line = 1;
    for (index, line) in text.lines().enumerate() {
        if pending.is_empty() {
            start_line = index + 1;
        }
        pending.push_str(line);
        pending.push('\n');
        let aliases = &shell.aliases;
        let parsed = parse(&pending, &|n: &str| aliases.get(n).cloned());
        let program = match parsed {
            Ok(program) => program,
            Err(error) if error.code == PARSE_INCOMPLETE => continue,
            Err(error) => {
                eprintln!("hzksh: {name}:{start_line}: {}", error.message);
                shell.last_status = 1;
                pending.clear();
                continue;
            }
        };
        pending.clear();
        shell.lineno = start_line;
        run_program(shell, &program, base);
        if shell.exit_requested.is_some() || crate::exec::jobs::interrupted() {
            return shell.last_status;
        }
        // `return` at the top of a sourced file leaves the file.
        if let Some(Flow::Return(status)) = shell.flow {
            shell.flow = None;
            shell.last_status = status;
            return status;
        }
    }
    if !pending.is_empty() {
        eprintln!("hzksh: {name}:{start_line}: unexpected end of file");
        shell.last_status = 1;
    }
    shell.last_status
}

/// Runs a file in the current shell.
pub fn source_file(shell: &mut Shell, path: &Path) -> Result<i32, ShellError> {
    source_with(shell, path, &Streams::inherit())
}

/// Runs a file with `base` as its streams (`source file > out`).
fn source_with(shell: &mut Shell, path: &Path, base: &Streams) -> Result<i32, ShellError> {
    crate::exec::nested(shell, "source", |shell| source_nested(shell, path, base))
}

fn source_nested(shell: &mut Shell, path: &Path, base: &Streams) -> Result<i32, ShellError> {
    let text = std::fs::read_to_string(path).map_err(|error| {
        ShellError::new(SOURCE_NOT_FOUND, format!("{}: {error}", path.display()))
    })?;
    let name = path.display().to_string();
    // `$HZKSH_SOURCE`: the file being run, while it runs.
    let outer = shell.var("HZKSH_SOURCE");
    shell.vars.set("HZKSH_SOURCE", &name);
    let status = run_script(shell, &name, &text, base);
    crate::builtins::trap::run_return(shell, base);
    match outer {
        Some(outer) => shell.vars.set("HZKSH_SOURCE", &outer),
        None => {
            shell.vars.unset("HZKSH_SOURCE");
        }
    }
    Ok(status)
}

/// `source file [args]` / `. file [args]`
pub fn source(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(file) = args.get(1) else {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            "source: filename required",
        ));
    };
    let path = shell.cwd.join(file);
    // `source file a b`: `$1`, `$2` are `a`, `b` while it runs, then back.
    if args.len() <= 2 {
        return source_with(shell, &path, &io.streams);
    }
    let saved = std::mem::replace(&mut shell.positional, args[2..].to_vec());
    let status = source_with(shell, &path, &io.streams);
    shell.positional = saved;
    status
}

fn write_new(path: &Path, text: &str) -> Result<bool, ShellError> {
    if path.exists() {
        return Ok(false);
    }
    let failed = |error: std::io::Error| {
        ShellError::new("RC_CREATE_FAILED", format!("{}: {error}", path.display()))
    };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    let mut file = std::fs::File::create_new(path).map_err(failed)?;
    file.write_all(text.as_bytes()).map_err(failed)?;
    Ok(true)
}

/// On first run, creates `~/.hzkshrc` and the config file from their
/// templates. Returns the paths it created.
/// What each file the first run creates is for.
fn purpose(path: &Path) -> &'static str {
    match path.file_name().and_then(|n| n.to_str()) {
        Some(".hzkshrc") => "aliases, PATH and abbreviations",
        _ => "prompt, theme and plugins",
    }
}

/// The block shown when the first run created the user's files: where they
/// are, what each holds, and what to do next.
pub fn first_run_message(created: &[PathBuf], home: &Path, color: bool) -> String {
    if created.is_empty() {
        return String::new();
    }
    let theme = crate::theme::current_theme();
    let muted_sgr = format!("\x1b[{}m", theme.muted.sgr());
    let (muted, bold, reset) = match color {
        true => (muted_sgr.as_str(), "\x1b[1m", "\x1b[0m"),
        false => ("", "", ""),
    };
    let shown: Vec<String> = created
        .iter()
        .map(|path| match path.strip_prefix(home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        })
        .collect();
    let width = shown.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let mut out = format!(
        "hzksh created your config {}\n",
        match created.len() {
            1 => "file",
            _ => "files",
        }
    );
    for (path, text) in created.iter().zip(&shown) {
        out.push_str(&format!(
            "  {bold}{text:<width$}{reset}   {muted}{}{reset}\n",
            purpose(path)
        ));
    }
    out.push_str(&format!(
        "  {muted}see the themes with{reset} hzksh theme list{muted}, and run{reset} reload {muted}after editing{reset}\n"
    ));
    out
}

pub fn create_user_files(home: &Path, config_file: &Path) -> Result<Vec<PathBuf>, ShellError> {
    let mut created = Vec::new();
    let rc = home.join(".hzkshrc");
    if write_new(&rc, DEFAULT_RC)? {
        created.push(rc);
    }
    if write_new(config_file, DEFAULT_CONFIG)? {
        created.push(config_file.to_owned());
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::Vars;

    #[test]
    fn first_run_block_aligns_paths() {
        let home = Path::new("/home/u");
        let created = [
            home.join(".hzkshrc"),
            home.join(".config/hzksh/config.toml"),
        ];
        assert_eq!(
            first_run_message(&created, home, false),
            "hzksh created your config files\n  \
             ~/.hzkshrc                    aliases, PATH and abbreviations\n  \
             ~/.config/hzksh/config.toml   prompt, theme and plugins\n  \
             see the themes with hzksh theme list, and run reload after editing\n"
        );
        assert_eq!(first_run_message(&[], home, false), "");
    }

    #[test]
    fn scripts_continue_after_errors_and_join_lines() {
        let mut shell = Shell::new(Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        let script = "A=1\nB=$(echo \\\n two)\necho ) oops\nalias x='echo hi'\nC='multi\nline'\n";
        run_script(&mut shell, "test", script, &Streams::inherit());
        assert_eq!(shell.vars.get("A"), Some("1"));
        assert_eq!(shell.vars.get("B"), Some("two"));
        assert_eq!(shell.vars.get("C"), Some("multi\nline"));
        assert_eq!(shell.aliases.get("x").map(String::as_str), Some("echo hi"));
    }

    #[test]
    fn exit_stops_the_script() {
        let mut shell = Shell::new(Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        run_script(
            &mut shell,
            "test",
            "A=1\nexit 3\nA=2\n",
            &Streams::inherit(),
        );
        assert_eq!(shell.vars.get("A"), Some("1"));
        assert_eq!(shell.exit_requested, Some(3));
    }

    #[test]
    fn first_run_creates_files_once() {
        let home = std::env::temp_dir().join(format!("hzksh-rc-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let config = home.join(".config/hzksh/config.toml");

        let created = create_user_files(&home, &config).unwrap();
        assert_eq!(created.len(), 2);
        let rc = std::fs::read_to_string(home.join(".hzkshrc")).unwrap();
        assert_eq!(rc, DEFAULT_RC);
        assert!(create_user_files(&home, &config).unwrap().is_empty());

        std::fs::remove_dir_all(home).unwrap();
    }
}
