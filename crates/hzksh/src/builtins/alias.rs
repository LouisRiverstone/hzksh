//! `alias`, `unalias`, `abbr`, `bind`.

use std::io::Write;

use hzksh_api::Key;

use super::core::quote;
use super::io_error;
use crate::ShellError;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::shell::{Shell, UserBinding};

pub const BIND_INVALID_KEY: &str = "BIND_INVALID_KEY";

/// `alias name='value'`: a line that defines it again. With `color` the
/// value is highlighted like a command line, unless its quotes need
/// escaping.
fn alias_line(name: &str, value: &str, color: bool) -> String {
    if !color || value.contains('\'') {
        return format!("alias {name}='{}'", value.replace('\'', r"'\''"));
    }
    let dim = nu_ansi_term::Style::new().dimmed();
    format!(
        "{}{}{}",
        dim.paint(format!("alias {name}='")),
        paint_code(value, &crate::theme::current_theme()),
        dim.paint("'")
    )
}

/// `alias`, `alias -p`, `alias name`, `alias name=value ...`
pub fn alias(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut rest = &args[1..];
    let all = rest.is_empty() || rest.first().is_some_and(|arg| arg == "-p");
    if rest.first().is_some_and(|arg| arg == "-p" || arg == "--") {
        rest = &rest[1..];
    }
    let color = io.tty() && shell.var("NO_COLOR").is_none();
    if all {
        let mut entries: Vec<_> = shell.aliases.iter().collect();
        entries.sort_unstable();
        for (name, value) in entries {
            writeln!(io.stdout, "{}", alias_line(name, value, color)).map_err(io_error)?;
        }
    }
    let mut status = 0;
    for arg in rest {
        if let Some((name, value)) = arg.split_once('=').filter(|(name, _)| !name.is_empty()) {
            shell.aliases.insert(name.to_owned(), value.to_owned());
            shell.alias_owners.remove(name);
            continue;
        }
        match shell.aliases.get(arg) {
            Some(value) => {
                writeln!(io.stdout, "{}", alias_line(arg, value, color)).map_err(io_error)?
            }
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
/// `abbr` lists them (global ones with `-g`, the plugin that made one as
/// a comment), `abbr [-g] name=expansion` or `abbr [-g] name expansion...`
/// defines one, `abbr -e name...` erases. In the expansion, a `%` that is
/// not part of `%s` or `%F` marks where the cursor goes.
pub fn abbr(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|flag| flag == "--suggest") {
        return super::suggest::suggest(shell, &args[2..], io);
    }
    let mut args = &args[1..];
    let global = args
        .first()
        .is_some_and(|flag| matches!(flag.as_str(), "-g" | "--global"));
    if global {
        args = &args[1..];
    }
    let Some(first) = args.first() else {
        let mut names: Vec<&String> = shell.abbreviations.keys().collect();
        names.sort_unstable();
        for name in names {
            let flag = match shell.global_abbreviations.contains(name) {
                true => "-g ",
                false => "",
            };
            let value = quote(&shell.abbreviations[name]);
            let origin = match shell.abbr_owners.get(name) {
                Some(owner) => format!("  # {owner} plugin"),
                None => String::new(),
            };
            writeln!(io.stdout, "abbr {flag}{name}={value}{origin}").map_err(io_error)?;
        }
        return Ok(0);
    };
    if matches!(first.as_str(), "-e" | "--erase") {
        let mut status = 0;
        for name in &args[1..] {
            if shell.abbreviations.remove(name).is_none() {
                let line = crate::error::line(&format!("abbr: {name}: not found"), false);
                io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                status = 1;
            }
            shell.global_abbreviations.remove(name);
            shell.abbr_owners.remove(name);
        }
        return Ok(status);
    }
    let (name, expansion) = match first.split_once('=') {
        Some((name, value)) => (
            name.to_owned(),
            std::iter::once(value.to_owned())
                .chain(args[1..].iter().cloned())
                .collect::<Vec<_>>()
                .join(" "),
        ),
        None => (first.clone(), args[1..].join(" ")),
    };
    if name.is_empty() || expansion.is_empty() {
        return Err(ShellError::new(
            "BUILTIN_USAGE",
            "abbr: missing expansion (abbr name=expansion)",
        ));
    }
    match global {
        true => shell.global_abbreviations.insert(name.clone()),
        false => shell.global_abbreviations.remove(&name),
    };
    shell.abbr_owners.remove(&name);
    shell.abbreviations.insert(name, expansion);
    Ok(0)
}

/// Where in `expansion` the cursor goes: the first `%` not followed by a
/// letter or digit (so `printf %s` and `date +%F` keep theirs).
pub fn cursor_mark(expansion: &str) -> Option<usize> {
    expansion.match_indices('%').map(|(at, _)| at).find(|&at| {
        !expansion[at + 1..]
            .chars()
            .next()
            .is_some_and(char::is_alphanumeric)
    })
}

/// `bind key command`, `bind key --edit command`, `bind -e key`, `bind`.
/// `bind --all`: every key that does something, and what.
fn all_keys(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    use crate::editor::keys::{EDITING_KEYS, SHELL_KEYS};
    crate::startup::load_deferred_plugins(shell);
    let vi = shell
        .config
        .section("editor")
        .and_then(|editor| editor.get("mode"))
        .and_then(toml::Value::as_str)
        == Some("vi");
    let mut sections: Vec<(String, Vec<(String, String)>)> = Vec::new();
    let pairs = |list: &[(&str, &str)]| {
        list.iter()
            .map(|(key, what)| ((*key).to_owned(), (*what).to_owned()))
            .collect::<Vec<_>>()
    };
    sections.push(("shell".to_owned(), pairs(SHELL_KEYS)));
    match vi {
        true => sections.push((
            "editing (vi mode)".to_owned(),
            vec![("esc".to_owned(), "normal mode: the vi keys".to_owned())],
        )),
        false => sections.push(("editing".to_owned(), pairs(EDITING_KEYS))),
    }
    let plugins: Vec<(String, String)> = shell
        .plugins
        .registry
        .bindings
        .iter()
        .filter(|binding| !shell.plugins.is_disabled(binding.owner))
        .map(|binding| {
            (
                binding.item.0.to_string(),
                format!("plugin {}", binding.owner),
            )
        })
        .collect();
    sections.push(("plugins".to_owned(), plugins));
    let yours: Vec<(String, String)> = shell
        .user_bindings
        .iter()
        .map(|binding| {
            let edit = if binding.edit { " (into the line)" } else { "" };
            (
                binding.key.to_string(),
                format!("{}{edit}", binding.command),
            )
        })
        .collect();
    sections.push(("yours (bind)".to_owned(), yours));
    let width = sections
        .iter()
        .flat_map(|(_, keys)| keys.iter().map(|(key, _)| key.chars().count()))
        .max()
        .unwrap_or(0);
    for (title, keys) in sections.iter().filter(|(_, keys)| !keys.is_empty()) {
        writeln!(io.stdout, "{title}").map_err(io_error)?;
        for (key, what) in keys {
            writeln!(io.stdout, "  {key:<width$}  {what}").map_err(io_error)?;
        }
    }
    Ok(0)
}

pub fn bind(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let parse_key = |text: &str| {
        text.parse::<Key>()
            .map_err(|error| ShellError::new(BIND_INVALID_KEY, format!("bind: {error}")))
    };
    match args.get(1).map(String::as_str) {
        Some("-a" | "--all") => all_keys(shell, io),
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

#[cfg(test)]
mod tests {
    use super::cursor_mark;

    #[test]
    fn cursor_mark_skips_format_specifiers() {
        assert_eq!(cursor_mark("git commit -m \"%\""), Some(15));
        assert_eq!(cursor_mark("printf '%s\\n' %"), Some(14));
        assert_eq!(cursor_mark("date +%F"), None);
        assert_eq!(cursor_mark("git status"), None);
    }
}
