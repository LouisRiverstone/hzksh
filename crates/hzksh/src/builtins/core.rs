//! `cd`, `pwd`, `echo`, `exit`, `export`, `unset`, `type`, `rehash`,
//! `reload`, `true`, `false`, `:`.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;

use hzksh_api::ui::Role;

use super::io_error;
use crate::ShellError;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "BUILTIN_USAGE";

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new(USAGE, message)
}

pub fn colon(_: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    Ok(0)
}

pub fn falsy(_: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    Ok(1)
}

/// `cd [dir | -]`: no argument goes home, `-` goes back to `$OLDPWD`.
/// `dir` resolved against `CDPATH` (`a:b`; an empty entry is `.`) when it
/// is a plain relative name found there. `None` keeps the usual lookup.
fn in_cdpath(shell: &Shell, dir: &str) -> Option<std::path::PathBuf> {
    if dir.starts_with('/')
        || dir.starts_with("./")
        || dir.starts_with("../")
        || dir == "."
        || dir == ".."
    {
        return None;
    }
    let cdpath = shell.var("CDPATH")?;
    cdpath
        .split(':')
        .filter(|entry| !entry.is_empty() && *entry != ".")
        .map(|entry| shell.cwd.join(entry).join(dir))
        .find(|candidate| candidate.is_dir() && !shell.cwd.join(dir).is_dir())
}

/// `cd [-L|-P] [dir]`. `-L` keeps symbolic links in the new path (`..`
/// is taken off the text); `-P`, the default, resolves them.
pub fn cd(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut args = args;
    let mut logical = false;
    while let Some(flag) = args.get(1).filter(|a| matches!(a.as_str(), "-L" | "-P")) {
        logical = flag == "-L";
        args = &args[1..];
    }
    if args.len() > 2 {
        return Err(usage(
            "cd: too many arguments (quote a directory with spaces)",
        ));
    }
    // `cd @api/src`: a mark, unless a directory has that very name.
    if let Some(word) = args.get(1).filter(|word| !shell.cwd.join(word).is_dir())
        && let Some(found) = crate::marks::resolve(shell, word)
    {
        let dir =
            found.map_err(|error| ShellError::new(error.code, format!("cd: {}", error.message)))?;
        shell.change_dir(&dir, logical)?;
        return Ok(0);
    }
    if let Some(found) = args.get(1).and_then(|dir| in_cdpath(shell, dir)) {
        shell.change_dir(&found, logical)?;
        writeln!(io.stdout, "{}", shell.cwd.display()).map_err(io_error)?;
        return Ok(0);
    }
    let target = match args.get(1).map(String::as_str) {
        None => shell.var("HOME").ok_or_else(|| usage("cd: HOME not set"))?,
        Some("-") => {
            let previous = shell
                .var("OLDPWD")
                .ok_or_else(|| usage("cd: OLDPWD not set"))?;
            writeln!(io.stdout, "{previous}").map_err(io_error)?;
            previous
        }
        Some(dir) => dir.to_owned(),
    };
    // At the prompt, `cd notes.txt` goes where the file is.
    let target = match shell.job_control.is_some() && shell.cwd.join(&target).is_file() {
        true => Path::new(&target)
            .parent()
            .map(|dir| dir.to_string_lossy().into_owned())
            .filter(|dir| !dir.is_empty())
            .unwrap_or_else(|| ".".to_owned()),
        false => target,
    };
    let Err(error) = shell.change_dir(&crate::bytes::path(&target), logical) else {
        return Ok(0);
    };
    if !asks(shell) {
        return Err(error);
    }
    // At the prompt, a mistyped directory offers the near one, and one
    // that is nowhere near, the best `z` knows by that name.
    let Some(near) = near_directory(shell, &target).or_else(|| known_directory(shell, &target))
    else {
        return Err(error);
    };
    let home = shell.var("HOME").unwrap_or_default();
    let full = near.display().to_string();
    let shown = match full.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => full,
    };
    let question = format!("cd: {target}: no such directory. {shown}? [Y/n] ");
    let question = crate::i18n::tr(&question).into_owned();
    if !confirm(&question) {
        return Ok(1);
    }
    shell.change_dir(&near, logical)?;
    Ok(0)
}

/// Whether `cd` may ask before fixing a typo: the shell is interactive,
/// talking to a terminal, and `[cd] correct` is not off.
fn asks(shell: &Shell) -> bool {
    use std::io::IsTerminal;
    let enabled = shell
        .config
        .section("cd")
        .and_then(|table| table.get("correct"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true);
    enabled && shell.job_control.is_some() && std::io::stdin().is_terminal()
}

/// Asks `question` on the terminal; Enter or y means yes.
fn confirm(question: &str) -> bool {
    eprint!("{question}");
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim(), "" | "y" | "Y" | "yes" | "s" | "S")
}

/// The directory `z` knows best whose path ends like `target`.
fn known_directory(shell: &mut Shell, target: &str) -> Option<std::path::PathBuf> {
    // The `z` plugin's command, whatever `[plugins.z] command` named it.
    let name = shell
        .plugins
        .registry
        .commands
        .iter()
        .find(|(_, entry)| entry.owner == "z")
        .map(|(name, _)| name.clone())?;
    let mut args = vec![name, "-e".to_owned()];
    args.extend(
        target
            .split('/')
            .filter(|part| !part.is_empty() && *part != ".")
            .map(str::to_owned),
    );
    if args.len() < 3 {
        return None;
    }
    let (status, out) = crate::plugin_host::run_captured(shell, &args)?;
    let path = std::path::PathBuf::from(out.trim());
    (status == 0 && path.is_dir() && path != shell.cwd).then_some(path)
}

/// The directory `target` was probably meant to be: each part that does
/// not exist is swapped for the closest directory name where it should be
/// (`/usr/shrae` → `/usr/share`). `None` when a part has no close match.
pub fn near_directory(shell: &Shell, target: &str) -> Option<std::path::PathBuf> {
    let mut path = match target.starts_with('/') {
        true => std::path::PathBuf::from("/"),
        false => shell.cwd.clone(),
    };
    let mut changed = false;
    for part in Path::new(target).components() {
        let std::path::Component::Normal(name) = part else {
            path.push(part);
            continue;
        };
        let candidate = path.join(name);
        if candidate.is_dir() {
            path = candidate;
            continue;
        }
        let names: Vec<String> = std::fs::read_dir(&path)
            .ok()?
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        let typed = name.to_string_lossy();
        let near = hzksh_api::fuzzy::closest(&typed, names.iter().map(String::as_str))?;
        path.push(near);
        changed = true;
    }
    changed.then_some(path)
}

/// `pwd [-L|-P]`: `-P` resolves symbolic links.
pub fn pwd(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let physical = args.get(1).is_some_and(|flag| flag == "-P");
    let shown = match physical {
        true => shell
            .cwd
            .canonicalize()
            .unwrap_or_else(|_| shell.cwd.clone()),
        false => shell.cwd.clone(),
    };
    writeln!(io.stdout, "{}", shown.display()).map_err(io_error)?;
    Ok(0)
}

/// The escapes of `echo -e`: those of `printf %b` (`\n`, `\t`, `\a`,
/// `\0nnn`, `\xHH`, `\uHHHH`...), `\c` stopping the output.
fn unescape(text: &str) -> (String, bool) {
    super::printf::escapes(text, true)
}

/// `echo [-neE] args...`. Escapes are on by default.
pub fn echo(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut newline = true;
    // Scripts for sh or bash expect `\t` to stay as written unless `-e`.
    let mut escapes = !shell.options.posix;
    let mut rest = &args[1..];
    while let Some(flag) = rest.first().filter(|a| a.len() > 1 && a.starts_with('-')) {
        if !flag[1..].chars().all(|c| matches!(c, 'n' | 'e' | 'E')) {
            break;
        }
        newline &= !flag.contains('n');
        escapes = match (flag.contains('E'), flag.contains('e')) {
            (true, _) => false,
            (_, true) => true,
            _ => escapes,
        };
        rest = &rest[1..];
    }
    let joined = rest.join(" ");
    let (mut text, stopped) = match escapes {
        true => unescape(&joined),
        false => (joined, false),
    };
    // One buffer, one write(2): a redirected stdout has no buffer.
    if newline && !stopped {
        text.push('\n');
    }
    io.stdout.write_all(text.as_bytes()).map_err(io_error)?;
    Ok(0)
}

/// `logout [n]`: `exit` for a login shell; elsewhere an error, so a typo
/// does not close a shell you meant to keep.
pub fn logout(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if !shell.login {
        return Err(usage("logout: not a login shell: use `exit`"));
    }
    exit(shell, args, io)
}

pub fn exit(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let status = match args.get(1) {
        Some(code) => code
            .parse::<i64>()
            .map(super::flow::exit_byte)
            .map_err(|_| usage(format!("exit: bad status {code}")))?,
        None => shell.last_status,
    };
    if let Some(warning) = jobs_warning(shell) {
        let line = crate::error::line(&warning, false);
        io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
        return Ok(1);
    }
    shell.exit_requested = Some(status);
    Ok(status)
}

/// In a terminal, the first `exit` with jobs left warns instead of leaving
/// (a stopped job would be lost, a running one hung up); the next leaves.
pub fn jobs_warning(shell: &mut Shell) -> Option<String> {
    if shell.job_control.is_none() || shell.exit_warned {
        return None;
    }
    shell.jobs.poll();
    let stopped = shell
        .jobs
        .jobs
        .iter()
        .filter(|job| job.is_stopped())
        .count();
    let running = shell
        .jobs
        .jobs
        .iter()
        .filter(|job| !job.is_stopped() && !job.is_done())
        .count();
    let what = match (stopped, running) {
        (0, 0) => return None,
        (stopped, 0) => format!("{stopped} stopped"),
        (0, running) => format!("{running} running"),
        (stopped, running) => format!("{stopped} stopped and {running} running"),
    };
    shell.exit_warned = true;
    let noun = match stopped + running {
        1 => "job",
        _ => "jobs",
    };
    Some(format!(
        "{what} {noun} left (see `jobs`); exit again to leave"
    ))
}

/// `export NAME=value`, `export NAME`, or `export` alone to list.
/// `export -n NAME` keeps the variable but stops exporting it.
pub fn export(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    // `export -f name`: the function, for scripts run from here.
    if args.get(1).is_some_and(|flag| flag == "-f") {
        let mut status = 0;
        for name in &args[2..] {
            if !shell.export_function(name) {
                let line = crate::error::line(&format!("export: {name}: not a function"), false);
                io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                status = 1;
            }
        }
        return Ok(status);
    }
    if args.get(1).is_some_and(|flag| flag == "-n") {
        for name in &args[2..] {
            let name = name.split_once('=').map_or(name.as_str(), |(name, _)| name);
            shell.vars.attributes(name).exported = false;
        }
        shell.path_cache.clear();
        return Ok(0);
    }
    let names: Vec<&String> = args[1..].iter().filter(|a| *a != "-p").collect();
    if names.is_empty() {
        let mut exported: Vec<_> = shell
            .vars
            .exported()
            .filter(|(name, _)| !crate::shell::Vars::is_function_var(name))
            .collect();
        exported.sort_unstable();
        for (name, value) in exported {
            let value = match crate::present::on() {
                true => crate::present::masked(&shell.secrets, name, value),
                false => value,
            };
            writeln!(io.stdout, "export {name}={}", quote(value)).map_err(io_error)?;
        }
        return Ok(0);
    }
    let mut status = 0;
    for arg in names {
        let (name, value, append) = crate::exec::split_declaration(arg);
        if !crate::parse::is_valid_name(name) {
            let line = crate::error::line(&format!("export: {}", invalid_name(name)), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        }
        let assigned = value.map_or(Ok(()), |value| {
            crate::exec::assign_declaration(shell, name, value, append)
        });
        if let Err(error) = assigned {
            let line = crate::error::line(&format!("export: {}", error.message), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        }
        shell.vars.export(name, None);
    }
    shell.path_cache.clear();
    Ok(status)
}

/// Why `name` cannot name a variable.
fn invalid_name(name: &str) -> String {
    format!("`{name}`: not a valid name (letters, digits and _, not starting with a digit)")
}

/// `unset name...`, `unset -f function...`
pub fn unset(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let functions = args.get(1).is_some_and(|flag| flag == "-f");
    // `-n`: a `declare -n` reference itself, not the variable it names.
    let reference = args.get(1).is_some_and(|flag| flag == "-n");
    let start = if functions || reference || args.get(1).is_some_and(|flag| flag == "-v") {
        2
    } else {
        1
    };
    let mut status = 0;
    for name in &args[start..] {
        if functions {
            shell.functions.remove(name);
            shell.vars.unset(&crate::shell::Vars::function_var(name));
            continue;
        }
        let (base, index) = crate::parse::expand::split_subscript(name);
        // `unset name` with no such variable removes the function.
        let explicit = args.get(1).is_some_and(|flag| flag == "-v" || flag == "-n");
        let local = shell
            .local_frames
            .last()
            .is_some_and(|frame| frame.iter().any(|(saved, _)| saved == name));
        let target = shell.vars.target(name).into_owned();
        if !explicit
            && !local
            && shell.vars.get_own(&target).is_none()
            && shell.functions.remove(name).is_some()
        {
            shell.vars.unset(&crate::shell::Vars::function_var(name));
            continue;
        }
        if !crate::parse::is_valid_name(base) {
            let line = crate::error::line(&format!("unset: {}", invalid_name(base)), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        }
        if shell.vars.is_readonly(base) {
            let line = crate::error::line(&format!("unset: {base}: readonly variable"), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
            continue;
        }
        // `unset 'a[1]'` removes one element; `a[@]` the whole array.
        match index.filter(|index| !matches!(*index, "@" | "*")) {
            Some(index) => {
                let key = crate::exec::resolve_key(shell, base, index)?;
                shell.vars.unset_element(base, &key);
            }
            None if reference => {
                shell.vars.unset(base);
            }
            None => {
                let target = shell.vars.target(base).into_owned();
                shell.vars.unset(&target);
            }
        }
    }
    Ok(status)
}

/// Quotes a value for display so it can be pasted back.
pub fn quote(value: &str) -> String {
    if value.chars().any(|c| crate::bytes::raw_byte(c).is_some()) {
        return raw_quote(value);
    }
    let plain = value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_./:@%+=,".contains(c));
    if plain && !value.is_empty() {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// `value` as `$'...'`, its raw bytes as `\xHH`.
fn raw_quote(value: &str) -> String {
    let mut out = String::from("$'");
    for c in value.chars() {
        match (crate::bytes::raw_byte(c), c) {
            (Some(byte), _) => out.push_str(&format!("\\x{byte:02x}")),
            (None, '\'' | '\\') => {
                out.push('\\');
                out.push(c);
            }
            (None, _) => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// What a command name runs, in the order the shell looks.
pub enum Kind {
    Alias(String),
    Keyword,
    Function,
    Builtin,
    /// A command from the named plugin.
    Plugin(&'static str),
    File(std::path::PathBuf),
}

/// What runs for `name`: the first match, or every match with `all`
/// (each executable of that name in `$PATH` included).
pub fn kinds(shell: &mut Shell, name: &str, all: bool) -> Vec<Kind> {
    let mut found = Vec::new();
    if let Some(alias) = shell.aliases.get(name) {
        found.push(Kind::Alias(alias.clone()));
    }
    if crate::parse::KEYWORDS.contains(&name) {
        found.push(Kind::Keyword);
    }
    if shell.functions.contains_key(name) {
        found.push(Kind::Function);
    }
    if shell.builtins.contains_key(name) {
        found.push(Kind::Builtin);
    }
    if let Some(entry) = shell.plugins.registry.commands.get(name) {
        found.push(Kind::Plugin(entry.owner));
    }
    if !all {
        if found.is_empty()
            && let Some(path) = shell.find_executable(name)
        {
            found.push(Kind::File(path));
        }
        // A script that has not loaded its plugins yet: one may have it.
        if found.is_empty() && shell.deferred_plugins.is_some() {
            crate::startup::load_deferred_plugins(shell);
            return kinds(shell, name, all);
        }
        found.truncate(1);
        return found;
    }
    if shell.deferred_plugins.is_some() {
        crate::startup::load_deferred_plugins(shell);
        return kinds(shell, name, all);
    }
    let path_var = shell.vars.get("PATH").unwrap_or_default().to_owned();
    let files = match name.contains('/') {
        true => shell.find_executable(name).into_iter().collect(),
        false => crate::exec::path_hash::search_all(name, &path_var),
    };
    found.extend(files.into_iter().map(Kind::File));
    found
}

/// The word `type -t` prints for a kind.
fn kind_word(kind: &Kind) -> &'static str {
    match kind {
        Kind::Alias(_) => "alias",
        Kind::Keyword => "keyword",
        Kind::Function => "function",
        Kind::Builtin | Kind::Plugin(_) => "builtin",
        Kind::File(_) => "file",
    }
}

/// `type [-at] name...`: says what each name runs. `-a` lists every match,
/// `-t` prints one word (alias, keyword, function, builtin, file).
pub fn type_of(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut all = false;
    let mut terse = false;
    // `-p`: only a file's path; `-P`: search `PATH` even for builtins.
    let mut path_only = false;
    let mut force_path = false;
    let mut names = &args[1..];
    while let Some(flag) = names.first().filter(|a| a.len() > 1 && a.starts_with('-')) {
        all |= flag.contains('a');
        terse |= flag.contains('t');
        path_only |= flag.contains('p') || flag.contains('P');
        force_path |= flag.contains('P');
        names = &names[1..];
    }
    if path_only {
        return type_paths(shell, names, all, force_path, io);
    }
    let mut status = 0;
    let color = io.tty() && shell.var("NO_COLOR").is_none();
    // The kind of name, in the theme's highlight color when `color`.
    let colors = crate::theme::current_theme().colors(color);
    let paint = |role: Option<Role>, text: String| match role {
        Some(role) => colors.paint(role, &text),
        None => colors.strong(None, &text),
    };
    for name in names {
        let found = kinds(shell, name, all);
        if found.is_empty() {
            status = 1;
            if !terse {
                let line = format!(
                    "{} {}",
                    paint(None, name.clone()),
                    paint(Some(Role::Error), "not found".into())
                );
                writeln!(io.stderr, "{line}").map_err(io_error)?;
            }
            continue;
        }
        for kind in &found {
            if terse {
                writeln!(io.stdout, "{}", kind_word(kind)).map_err(io_error)?;
                continue;
            }
            let shown = paint(None, name.clone());
            let line = match kind {
                Kind::Alias(value) => {
                    format!(
                        "{shown} is an alias for {}",
                        paint(Some(Role::String), value.clone())
                    )
                }
                Kind::Keyword => format!(
                    "{shown} is a {}",
                    paint(Some(Role::Keyword), "reserved word".into())
                ),
                Kind::Function => {
                    let body = shell
                        .functions
                        .get(name.as_str())
                        .map(|body| crate::parse::print::function(name, body))
                        .unwrap_or_default();
                    let body = match color {
                        true => paint_code(&body, &crate::theme::current_theme()),
                        false => body,
                    };
                    format!(
                        "{shown} is a {}\n{body}",
                        paint(Some(Role::Command), "shell function".into())
                    )
                }
                Kind::Builtin => format!(
                    "{shown} is a {}",
                    paint(Some(Role::Command), "shell builtin".into())
                ),
                Kind::Plugin(owner) => {
                    let owner = paint(Some(Role::Accent), (*owner).to_owned());
                    format!("{shown} is a command from plugin {owner}")
                }
                Kind::File(path) => {
                    format!(
                        "{shown} is {}",
                        paint(Some(Role::Command), path.display().to_string())
                    )
                }
            };
            writeln!(io.stdout, "{line}").map_err(io_error)?;
        }
    }
    Ok(status)
}

/// `type -p` / `type -P`: the path of each name's file, one per line.
/// `-p` prints nothing for a name that runs as something else; `-P`
/// searches `PATH` anyway.
fn type_paths(
    shell: &mut Shell,
    names: &[String],
    all: bool,
    force_path: bool,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let mut status = 0;
    for name in names {
        let first = kinds(shell, name, false).into_iter().next();
        let shadowed = !force_path && !matches!(first, None | Some(Kind::File(_)));
        if shadowed {
            continue;
        }
        let paths: Vec<std::path::PathBuf> = match (all, name.contains('/')) {
            (_, true) | (false, false) => shell.find_executable(name).into_iter().collect(),
            (true, false) => {
                let path_var = shell.vars.get("PATH").unwrap_or_default().to_owned();
                crate::exec::path_hash::search_all(name, &path_var)
            }
        };
        if paths.is_empty() {
            status = 1;
        }
        for path in paths {
            writeln!(io.stdout, "{}", path.display()).map_err(io_error)?;
        }
    }
    Ok(status)
}

pub fn rehash(shell: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    shell.path_cache.clear();
    Ok(0)
}

/// Path of the running binary. Once `hzksh rebuild` replaced the file,
/// Linux reports it as `/path/hzksh (deleted)`: the new file is at `/path/hzksh`.
pub fn current_binary() -> std::io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?;
    let text = path.to_string_lossy();
    match text.strip_suffix(" (deleted)") {
        Some(live) => Ok(live.into()),
        None => Ok(path),
    }
}

/// Replaces the shell with a fresh copy that re-reads every config file
/// (and picks up a binary swapped in by `hzksh rebuild`).
pub fn reload(shell: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let binary = current_binary().map_err(io_error)?;
    let error = std::process::Command::new(binary)
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd)
        .exec();
    Err(io_error(error))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescape_handles_sequences() {
        assert_eq!(unescape(r"a\nb\tc\\d"), ("a\nb\tc\\d".into(), false));
        assert_eq!(unescape(r"x\cy"), ("x".into(), true));
        assert_eq!(unescape(r"\q"), (r"\q".into(), false));
        assert_eq!(
            unescape(r#"\x41|\0101|\u00e9|\a\v\f\r|\e|\"|\101"#),
            ("A|A|é|\x07\x0b\x0c\r|\x1b|\\\"|\\101".into(), false)
        );
    }

    #[test]
    fn quote_only_when_needed() {
        assert_eq!(quote("/usr/bin:/bin"), "/usr/bin:/bin");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(""), "''");
    }

    /// Keeps each write apart, to count them.
    #[derive(Clone, Default)]
    struct Writes(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

    impl Write for Writes {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let part = String::from_utf8_lossy(buf).into_owned();
            self.0.borrow_mut().push(part);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn echo_writes_each_line_once() {
        let mut shell = Shell::new(crate::shell::Vars::from_env(), std::env::temp_dir());
        let cases: [(&[&str], &str); 5] = [
            (&["a", "b"], "a b\n"),
            (&["-n", "a"], "a"),
            (&["-e", r"a\cb"], "a"),
            (&[], "\n"),
            (&["--", "x"], "-- x\n"),
        ];
        for (args, expected) in cases {
            let writes = Writes::default();
            let mut io = StdIo::from_streams(crate::exec::redirect::Streams::inherit());
            io.stdout = Box::new(writes.clone());
            let args: Vec<String> = ["echo"].iter().chain(args).map(|a| a.to_string()).collect();
            assert_eq!(echo(&mut shell, &args, &mut io).ok(), Some(0));
            assert_eq!(*writes.0.borrow(), [expected]);
        }
    }
}

#[cfg(test)]
mod near_directory_tests {
    #[test]
    fn each_missing_part_takes_the_closest_directory() {
        let shell = crate::shell::Shell::new(crate::shell::Vars::from_env(), std::env::temp_dir());
        let near = |target: &str| super::near_directory(&shell, target);
        assert_eq!(near("/usr/shrae"), Some("/usr/share".into()));
        assert_eq!(near("/usr/shrae/dco"), Some("/usr/share/doc".into()));
        assert_eq!(near("/usr/share"), None);
        assert_eq!(near("/usr/zzzzzzzz"), None);
    }
}
