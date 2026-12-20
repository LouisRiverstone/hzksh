//! `alias`, `unalias`, `abbr`, `bind`.

use std::collections::HashMap;
use std::io::Write;

use hzksh_api::Key;

use super::core::quote;
use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::{Shell, UserBinding};

pub const BIND_INVALID_KEY: &str = "BIND_INVALID_KEY";

fn list(map: &HashMap<String, String>, prefix: &str, io: &mut StdIo) -> Result<(), ShellError> {
    let mut entries: Vec<_> = map.iter().collect();
    entries.sort_unstable();
    for (name, value) in entries {
        writeln!(io.stdout, "{prefix}{name}={}", quote(value)).map_err(io_error)?;
    }
    Ok(())
}

/// `alias`, `alias name`, `alias name=value ...`
pub fn alias(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() == 1 {
        list(&shell.aliases, "", io)?;
        return Ok(0);
    }
    let mut status = 0;
    for arg in &args[1..] {
        if let Some((name, value)) = arg.split_once('=') {
            shell.aliases.insert(name.to_owned(), value.to_owned());
            shell.alias_owners.remove(name);
            continue;
        }
        match shell.aliases.get(arg) {
            Some(value) => writeln!(io.stdout, "{arg}={}", quote(value)).map_err(io_error)?,
            None => {
                let line = crate::error::line(&format!("alias: {arg}: not found"), false);
                io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                status = 1;
            }
        }
    }
    Ok(status)
}

pub fn unalias(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|a| a == "-a") {
        shell.aliases.clear();
        return Ok(0);
    }
    let mut status = 0;
    for name in &args[1..] {
        if shell.aliases.remove(name.as_str()).is_some() {
            continue;
        }
        let line = crate::error::line(&format!("unalias: {name}: not found"), false);
        io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
        status = 1;
    }
    Ok(status)
}

/// `abbr`, `abbr name expansion...`, `abbr -e name` (erase).
pub fn abbr(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    match args.get(1).map(String::as_str) {
        None => {
            list(&shell.abbreviations, "abbr ", io)?;
            Ok(0)
        }
        Some("-e" | "--erase") => {
            for name in &args[2..] {
                shell.abbreviations.remove(name);
            }
            Ok(0)
        }
        Some(name) => {
            let expansion = args[2..].join(" ");
            if expansion.is_empty() {
                return Err(ShellError::new("BUILTIN_USAGE", "abbr: missing expansion"));
            }
            shell.abbreviations.insert(name.to_owned(), expansion);
            Ok(0)
        }
    }
}

/// `bind key command`, `bind key --edit command`, `bind -e key`, `bind`.
pub fn bind(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let parse_key = |text: &str| {
        text.parse::<Key>()
            .map_err(|error| ShellError::new(BIND_INVALID_KEY, format!("bind: {error}")))
    };
    match args.get(1).map(String::as_str) {
        None => {
            for binding in &shell.user_bindings {
                let edit = if binding.edit { " --edit" } else { "" };
                writeln!(
                    io.stdout,
                    "bind {}{edit} {}",
                    binding.key,
                    quote(&binding.command)
                )
                .map_err(io_error)?;
            }
            Ok(0)
        }
        Some("-e" | "--erase") => {
            for text in &args[2..] {
                let key = parse_key(text)?;
                shell.user_bindings.retain(|b| b.key != key);
            }
            Ok(0)
        }
        Some(key_text) => {
            let key = parse_key(key_text)?;
            let edit = args.get(2).is_some_and(|a| a == "--edit");
            let command = args[if edit { 3 } else { 2 }..].join(" ");
            if command.is_empty() {
                return Err(ShellError::new("BUILTIN_USAGE", "bind: missing command"));
            }
            shell.user_bindings.retain(|b| b.key != key);
            shell.user_bindings.push(UserBinding { key, command, edit });
            Ok(0)
        }
    }
}
