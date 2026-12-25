//! `complete`: simple completions for a command without writing a plugin.

use std::io::Write;

use super::{io_error, quote};
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::{CompleteSpec, Shell};

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new("BUILTIN_USAGE", format!("complete: {}", message.into()))
}

/// The line that defines `spec` for `name` again.
fn describe(name: &str, spec: &CompleteSpec) -> String {
    let mut line = String::from("complete");
    if let Some(function) = &spec.function {
        line.push_str(" -F ");
        line.push_str(&quote(function));
    }
    if !spec.words.is_empty() {
        line.push_str(" -W ");
        line.push_str(&quote(&spec.words.join(" ")));
    }
    if spec.dirs {
        line.push_str(" -d");
    }
    if spec.files {
        line.push_str(" -f");
    }
    format!("{line} {}", quote(name))
}

/// `complete [-F func] [-W words] [-d] [-f] name...` sets what Tab offers after
/// `name`: what the function answers, the words, directories, files. `complete -r name...` removes
/// it, `complete [-p] [name...]` prints the definitions.
pub fn complete(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut spec = CompleteSpec::default();
    // `ignored`: bash options accepted so completion scripts load quietly.
    let (mut remove, mut print, mut ignored) = (false, false, false);
    let mut rest = args[1..].iter();
    let mut names: Vec<&String> = Vec::new();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-W" => {
                let words = rest.next().ok_or_else(|| usage("-W: missing word list"))?;
                spec.words
                    .extend(words.split_whitespace().map(str::to_owned));
            }
            "-d" => spec.dirs = true,
            "-f" => spec.files = true,
            "-r" => remove = true,
            "-p" => print = true,
            "-A" => match rest.next().map(String::as_str) {
                Some("directory") => spec.dirs = true,
                Some("file") => spec.files = true,
                _ => ignored = true,
            },
            "-F" => {
                let function = rest.next().ok_or_else(|| usage("-F: missing function"))?;
                spec.function = Some(function.clone());
            }
            // A command run at Tab, and how to show the words.
            "-C" | "-G" | "-X" | "-P" | "-S" | "-o" => {
                rest.next();
                ignored = true;
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                if !flag[1..].chars().all(|c| "abcegjksuvDEI".contains(c)) {
                    return Err(usage(format!("{flag}: unsupported option")));
                }
                ignored = true;
            }
            _ => names.push(arg),
        }
    }
    if remove {
        let all = names.is_empty();
        shell
            .completions
            .retain(|name, _| !all && !names.contains(&name));
        return Ok(0);
    }
    let defines = spec != CompleteSpec::default();
    if ignored && !defines && !print {
        return Ok(0);
    }
    if print || !defines {
        let mut listed: Vec<(&String, &CompleteSpec)> = shell
            .completions
            .iter()
            .filter(|(name, _)| names.is_empty() || names.contains(name))
            .collect();
        listed.sort_by(|a, b| a.0.cmp(b.0));
        for (name, spec) in &listed {
            writeln!(io.stdout, "{}", describe(name, spec)).map_err(io_error)?;
        }
        return Ok(i32::from(!names.is_empty() && listed.len() < names.len()));
    }
    // `complete -D -F loader`: no command named, nothing to remember.
    if names.is_empty() && ignored {
        return Ok(0);
    }
    if names.is_empty() {
        return Err(usage("missing command name"));
    }
    for name in names {
        shell.completions.insert(name.clone(), spec.clone());
    }
    Ok(0)
}

/// What `compgen` lists, from its options.
#[derive(Default)]
struct Sources {
    commands: bool,
    builtins: bool,
    aliases: bool,
    functions: bool,
    keywords: bool,
    variables: bool,
    exported: bool,
    files: bool,
    dirs: bool,
    words: Vec<String>,
}

impl Sources {
    fn action(&mut self, name: &str) -> Result<(), ShellError> {
        match name {
            "alias" => self.aliases = true,
            "builtin" => self.builtins = true,
            "command" => self.commands = true,
            "directory" => self.dirs = true,
            "export" => self.exported = true,
            "file" => self.files = true,
            "function" => self.functions = true,
            "keyword" => self.keywords = true,
            "variable" => self.variables = true,
            _ => return Err(compgen_usage(format!("unknown action {name}"))),
        }
        Ok(())
    }
}

fn compgen_usage(message: impl Into<String>) -> ShellError {
    ShellError::new("BUILTIN_USAGE", format!("compgen: {}", message.into()))
}

/// Entries of the directory `typed` points into that start like its last
/// part, as typed (`src/ma` gives `src/main.rs`); hidden ones only when
/// that part starts with a dot.
fn paths(shell: &Shell, typed: &str, dirs_only: bool) -> Vec<String> {
    let (dir, start) = match typed.rfind('/') {
        Some(at) => (&typed[..=at], &typed[at + 1..]),
        None => ("", typed),
    };
    let base = match dir {
        "" => shell.cwd.clone(),
        dir if dir.starts_with('/') => dir.into(),
        dir => shell.cwd.join(dir),
    };
    let Ok(entries) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| !dirs_only || entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.starts_with(start) && (start.starts_with('.') || !name.starts_with('.'))
        })
        .map(|name| format!("{dir}{name}"))
        .collect()
}

/// `compgen [-abcdefkv] [-A action] [-W words] [-P prefix] [-S suffix]
/// [word]`: prints the candidates of each kind that start with `word`, one
/// per line, for scripts and completion functions.
pub fn compgen(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut sources = Sources::default();
    let (mut prefix, mut suffix) = (String::new(), String::new());
    let mut word: Option<&str> = None;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let mut value = |what: &str| {
            rest.next()
                .cloned()
                .ok_or_else(|| compgen_usage(format!("{arg} needs {what}")))
        };
        match arg.as_str() {
            "-A" => sources.action(&value("an action")?)?,
            "-W" => {
                sources.words = value("a word list")?
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            }
            "-P" => prefix = value("a prefix")?,
            "-S" => suffix = value("a suffix")?,
            "--" => word = rest.next().map(String::as_str),
            flags if flags.starts_with('-') && flags.len() > 1 => {
                for flag in flags[1..].chars() {
                    match flag {
                        'a' => sources.aliases = true,
                        'b' => sources.builtins = true,
                        'c' => sources.commands = true,
                        'd' => sources.dirs = true,
                        'e' => sources.exported = true,
                        'f' => sources.files = true,
                        'k' => sources.keywords = true,
                        'v' => sources.variables = true,
                        _ => return Err(compgen_usage(format!("unknown option -{flag}"))),
                    }
                }
            }
            typed => word = Some(typed),
        }
    }
    let typed = word.unwrap_or_default();
    let mut found: Vec<String> = sources.words.clone();
    let commands = sources.commands;
    if sources.builtins || commands {
        found.extend(shell.builtins.keys().map(|name| (*name).to_owned()));
    }
    if sources.aliases || commands {
        found.extend(shell.aliases.keys().cloned());
    }
    if sources.functions || commands {
        found.extend(shell.functions.keys().cloned());
    }
    if sources.keywords || commands {
        found.extend(crate::parse::KEYWORDS.iter().map(|name| (*name).to_owned()));
    }
    if commands {
        let path = shell.vars.get("PATH").unwrap_or_default().to_owned();
        found.extend(crate::editor::commands::scan(&path));
    }
    if sources.variables {
        found.extend(shell.vars.iter().map(|(name, _)| name.clone()));
    }
    if sources.exported {
        found.extend(shell.vars.exported().map(|(name, _)| name.to_owned()));
    }
    found.retain(|candidate| candidate.starts_with(typed));
    if sources.files || sources.dirs {
        found.extend(paths(shell, typed, !sources.files));
    }
    found.sort();
    found.dedup();
    if found.is_empty() {
        return Ok(1);
    }
    for candidate in &found {
        writeln!(io.stdout, "{prefix}{candidate}{suffix}").map_err(io_error)?;
    }
    Ok(0)
}
