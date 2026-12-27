//! Startup files: `source`, `~/.hzkshrc`, and the first-run templates.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::config::DEFAULT_CONFIG;
use crate::exec::redirect::{StdIo, Streams};
use crate::exec::run_program;
use crate::parse::lexer::PARSE_INCOMPLETE;
use crate::parse::parse;
use crate::shell::{Flow, Shell};

pub const RC_LINE_FAILED: &str = "RC_LINE_FAILED";
/// Next to config.toml; its first line points to it.
pub const SCHEMA_FILE: &str = "config.schema.json";
pub const SOURCE_NOT_FOUND: &str = "SOURCE_NOT_FOUND";
pub const DEFAULT_RC: &str = include_str!("../assets/hzkshrc.default");

/// Runs a script's text. Commands spanning lines (open quotes, trailing
/// `|`, blocks) are collected first. A broken command is reported with its
/// line number and the rest still runs.
pub fn run_script(shell: &mut Shell, name: &str, text: &str, base: &Streams) -> i32 {
    let outer = crate::error::set_location(None);
    let status = run_lines(shell, name, text, base);
    crate::error::set_location(outer);
    status
}

fn run_lines(shell: &mut Shell, name: &str, text: &str, base: &Streams) -> i32 {
    let mut pending = String::new();
    let mut start_line = 1;
    // The word an open block needs to close: a line without it cannot
    // complete the command, so it is not parsed again (parsing the whole
    // block at each of its lines made long functions quadratic).
    let mut closer: Option<String> = None;
    for (index, line) in text.lines().enumerate() {
        if pending.is_empty() {
            start_line = index + 1;
        }
        pending.push_str(line);
        pending.push('\n');
        if closer.as_ref().is_some_and(|word| !has_word(line, word)) {
            continue;
        }
        let aliases = &shell.aliases;
        let parsed = parse(&pending, &|n: &str| aliases.get(n).cloned());
        closer = None;
        let program = match parsed {
            Ok(program) => program,
            Err(error) if error.code == PARSE_INCOMPLETE => {
                closer = crate::parse::missing_closer(&error).map(str::to_owned);
                continue;
            }
            Err(error) => {
                crate::error::set_location(Some(crate::error::Place::new(name, start_line)));
                ShellError::new(error.code, error.message).print();
                crate::error::set_location(None);
                // A script stops: running on would run the rest out of its
                // block. In an interactive shell the file goes on, so one bad
                // line in the rc file does not lose the aliases after it.
                shell.last_status = crate::exec::STATUS_SYNTAX;
                if shell.job_control.is_none() {
                    return shell.last_status;
                }
                pending.clear();
                continue;
            }
        };
        pending.clear();
        shell.lineno = start_line;
        crate::error::set_location(Some(crate::error::Place::new(name, start_line)));
        run_program(shell, &program, base);
        crate::error::set_location(None);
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
    // A `\` on the last line has nothing to join: it is dropped.
    if pending.ends_with("\\\n") {
        pending.truncate(pending.len() - 2);
        pending.push('\n');
        let aliases = &shell.aliases;
        if let Ok(program) = parse(&pending, &|n: &str| aliases.get(n).cloned()) {
            shell.lineno = start_line;
            crate::error::set_location(Some(crate::error::Place::new(name, start_line)));
            run_program(shell, &program, base);
            crate::error::set_location(None);
            return shell.last_status;
        }
    }
    if !pending.is_empty() {
        let aliases = &shell.aliases;
        let why = match parse(&pending, &|n: &str| aliases.get(n).cloned()) {
            Err(error) => format!("{}, the file ended first", error.message),
            Ok(_) => "unexpected end of file".to_owned(),
        };
        crate::error::set_location(Some(crate::error::Place::new(name, start_line)));
        ShellError::new(PARSE_INCOMPLETE, why).print();
        crate::error::set_location(None);
        shell.last_status = crate::exec::STATUS_SYNTAX;
    }
    shell.last_status
}

/// Whether `word` appears in `line` as a word of its own (`fi`, `fi;`,
/// `done <file`), as a closing keyword must; not inside `file` or `${x}`.
fn has_word(line: &str, word: &str) -> bool {
    let before = |c: char| c.is_whitespace() || ";&|()".contains(c);
    let after = |c: char| c.is_whitespace() || ";&|)<>".contains(c);
    line.match_indices(word).any(|(at, _)| {
        let open = line[..at].chars().next_back().is_none_or(before);
        let close = line[at + word.len()..].chars().next().is_none_or(after);
        open && close
    })
}

/// Whether the file's first line asks for sh or bash (`#!/bin/sh`,
/// `#!/usr/bin/env bash`): such a script runs in posix mode.
pub fn wants_posix(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut first = String::new();
    let _ = std::io::BufRead::read_line(&mut std::io::BufReader::new(file).take(256), &mut first);
    shebang_wants_posix(&first)
}

fn shebang_wants_posix(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("#!") else {
        return false;
    };
    let mut words = rest.split_whitespace();
    let mut program = words
        .next()
        .unwrap_or_default()
        .rsplit('/')
        .next()
        .unwrap_or_default();
    if program == "env" {
        program = words
            .find(|word| !word.starts_with('-'))
            .unwrap_or_default();
    }
    matches!(program, "sh" | "bash" | "dash" | "ksh" | "mksh")
}

/// Runs a file in the current shell.
pub fn source_file(shell: &mut Shell, path: &Path) -> Result<i32, ShellError> {
    source_with(shell, path, &Streams::inherit())
}

/// Runs a file with `base` as its streams (`source file > out`).
fn source_with(shell: &mut Shell, path: &Path, base: &Streams) -> Result<i32, ShellError> {
    let text = std::fs::read(path)
        .map(crate::bytes::decode_vec)
        .map_err(|error| {
            ShellError::new(SOURCE_NOT_FOUND, format!("{}: {error}", path.display()))
        })?;
    source_text(shell, path, &text, base)
}

fn source_text(
    shell: &mut Shell,
    path: &Path,
    text: &str,
    base: &Streams,
) -> Result<i32, ShellError> {
    crate::exec::nested(shell, "source", |shell| {
        source_nested(shell, path, text, base)
    })
}

fn source_nested(
    shell: &mut Shell,
    path: &Path,
    text: &str,
    base: &Streams,
) -> Result<i32, ShellError> {
    let name = path.display().to_string();
    // Errors name the file as short as it reads: from here, or from `~`.
    let home = shell.var("HOME").map(|home| crate::bytes::path(&home));
    let shown = match path.strip_prefix(&shell.cwd) {
        Ok(relative) if path.is_absolute() => relative.display().to_string(),
        _ => match home
            .as_deref()
            .and_then(|home| path.strip_prefix(home).ok())
        {
            Some(rest) => format!("~/{}", rest.display()),
            None => name.clone(),
        },
    };
    // `$HZKSH_SOURCE`: the file being run, while it runs.
    let outer = shell.var("HZKSH_SOURCE");
    shell.vars.set("HZKSH_SOURCE", &name);
    shell.sources.push(name.clone());
    // A file for sh or bash sourced here runs with their rules, then the
    // shell goes back to its own.
    let switched = !shell.options.posix && text.lines().next().is_some_and(shebang_wants_posix);
    shell.options.posix |= switched;
    let status = run_script(shell, &shown, text, base);
    if switched {
        shell.options.posix = false;
    }
    shell.sources.pop();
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
    // `source /dev/stdin`: the stdin of this command (a pipe, `<<<`), which
    // is not the shell's own fd 0 that the system path would open.
    let own = match file.as_str() {
        "/dev/stdin" => Some("0"),
        "/dev/fd/0" | "/dev/fd/1" | "/dev/fd/2" => file.strip_prefix("/dev/fd/"),
        _ => None,
    };
    let text = match own {
        Some(fd) => {
            let mut input = crate::builtins::flow::input_from_fd(shell, io, fd, "source")?;
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut input, &mut bytes)
                .map_err(|error| ShellError::new(SOURCE_NOT_FOUND, format!("{file}: {error}")))?;
            Some(crate::bytes::decode_vec(bytes))
        }
        None => None,
    };
    let path = find_sourced(shell, file);
    let run = |shell: &mut Shell| match &text {
        Some(text) => source_text(shell, &path, text, &io.streams),
        None => source_with(shell, &path, &io.streams),
    };
    // `source file a b`: `$1`, `$2` are `a`, `b` while it runs, then back.
    if args.len() <= 2 {
        return run(shell);
    }
    let saved = std::mem::replace(&mut shell.positional, args[2..].to_vec());
    let status = run(shell);
    shell.positional = saved;
    status
}

/// The file `source name` runs: for a name without `/` the first match in
/// `$PATH`, else `name` from the current directory.
fn find_sourced(shell: &Shell, file: &str) -> std::path::PathBuf {
    let here = shell.cwd.join(file);
    if file.contains('/') {
        return here;
    }
    let path = shell.var("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|dir| dir.join(file))
        .find(|candidate| candidate.is_file())
        .unwrap_or(here)
}

fn write_new(path: &Path, text: &str) -> Result<bool, ShellError> {
    // A link counts as the user's file even when it leads nowhere.
    if path.symlink_metadata().is_ok() {
        if !path.exists() {
            ShellError::new(
                "RC_LINK_DANGLING",
                format!(
                    "{} is a link to a missing file; left as it is",
                    path.display()
                ),
            )
            .print();
        }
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
    out.push_str(&format!(
        "  {muted}new here?{reset} hzksh tour {muted}is a five-minute lesson{reset}\n"
    ));
    crate::i18n::tr(&out).into_owned()
}

pub fn create_user_files(home: &Path, config_file: &Path) -> Result<Vec<PathBuf>, ShellError> {
    let mut created = Vec::new();
    let rc = home.join(".hzkshrc");
    if write_new(&rc, DEFAULT_RC)? {
        created.push(rc);
    }
    if write_new(config_file, DEFAULT_CONFIG)? {
        created.push(config_file.to_owned());
        // For editors that complete and check the keys (`#:schema` on top).
        if let Some(dir) = config_file.parent() {
            let _ = std::fs::write(dir.join(SCHEMA_FILE), crate::config_check::schema());
        }
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    #[test]
    fn closers_are_found_only_as_words() {
        use super::has_word;
        assert!(has_word("fi", "fi"));
        assert!(has_word("  fi; echo", "fi"));
        assert!(has_word("done <list", "done"));
        assert!(has_word("x; }", "}"));
        assert!(has_word("}&", "}"));
        assert!(!has_word("echo file", "fi"));
        assert!(!has_word("echo ${x}", "}"));
        assert!(!has_word("undone", "done"));
    }

    #[test]
    fn long_functions_and_blocks_still_run() {
        let mut shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        let mut script = String::from("f() {\n");
        for n in 0..50 {
            script.push_str(&format!("  x{n}=\"${{HOME}} file\"\n"));
        }
        script.push_str("  if true; then\n    y=done\n  fi\n}\nf\n");
        run_script(&mut shell, "test", &script, &Streams::inherit());
        assert_eq!(shell.var("y").as_deref(), Some("done"));
        assert_eq!(shell.var("x49").map(|v| v.ends_with(" file")), Some(true));
    }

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
             see the themes with hzksh theme list, and run reload after editing\n  \
             new here? hzksh tour is a five-minute lesson\n"
        );
        assert_eq!(first_run_message(&[], home, false), "");
    }

    #[test]
    fn scripts_go_on_after_failures_and_stop_at_syntax_errors() {
        let mut shell = Shell::new(Vars::default(), std::env::temp_dir());
        crate::builtins::install(&mut shell);
        let script = "A=1\nB=$(echo \\\n two)\nfalse\nalias x='echo hi'\nC='multi\nline'\necho ) oops\nD=1\n";
        let status = run_script(&mut shell, "test", script, &Streams::inherit());
        assert_eq!(status, crate::exec::STATUS_SYNTAX);
        assert_eq!(shell.vars.get("A"), Some("1"));
        assert_eq!(shell.vars.get("B"), Some("two"));
        assert_eq!(shell.vars.get("C"), Some("multi\nline"));
        assert_eq!(shell.vars.get("D"), None);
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
        let home = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-rc-{}", std::process::id())),
        );
        std::fs::create_dir_all(&home).unwrap();
        let config = home.join(".config/hzksh/config.toml");

        let created = create_user_files(&home, &config).unwrap();
        assert_eq!(created.len(), 2);
        let rc = std::fs::read_to_string(home.join(".hzkshrc")).unwrap();
        assert_eq!(rc, DEFAULT_RC);
        assert!(create_user_files(&home, &config).unwrap().is_empty());

        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_dangling_rc_link_is_left_alone_and_config_is_still_created() {
        let home = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-dangling-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink(home.join("gone/rc"), home.join(".hzkshrc")).unwrap();
        let config = home.join(".config/hzksh/config.toml");
        let created = super::create_user_files(&home, &config);
        assert_eq!(created.unwrap(), vec![config]);
        assert!(!home.join("gone").exists());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
