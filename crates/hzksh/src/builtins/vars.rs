//! `path`, `vared` and `env diff`: looking at and changing variables.

use std::collections::BTreeMap;
use std::io::Write;

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "BUILTIN_USAGE";
const PATH_USAGE: &str = "usage: path add [-a] DIR... | path rm DIR... | path list | path clean";

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new(USAGE, message)
}

/// Expands a leading `~` (quoted in `path add '~/bin'`, or from a variable).
fn home_dir(shell: &Shell, dir: &str) -> String {
    let home = shell.var("HOME").unwrap_or_default();
    match dir.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{home}{rest}"),
        _ => dir.to_owned(),
    }
}

/// The same directory written another way: a trailing `/` dropped.
fn same(a: &str, b: &str) -> bool {
    let trim = |dir: &str| dir.len() > 1 && dir.ends_with('/');
    let a = if trim(a) { &a[..a.len() - 1] } else { a };
    let b = if trim(b) { &b[..b.len() - 1] } else { b };
    a == b
}

/// `$PATH` with `dirs` added at the front (`-a`: at the end). One already
/// there moves; nothing is ever written twice, so a reloaded rc file leaves
/// `$PATH` as it was.
pub fn path_with(current: &str, dirs: &[String], append: bool) -> String {
    let mut parts: Vec<&str> = current
        .split(':')
        .filter(|part| !part.is_empty() && !dirs.iter().any(|dir| same(dir, part)))
        .collect();
    let added = dirs.iter().map(String::as_str);
    match append {
        true => parts.extend(added),
        false => parts.splice(0..0, added).for_each(drop),
    }
    let mut seen: Vec<&str> = Vec::new();
    parts.retain(|part| {
        let first = !seen.iter().any(|dir| same(dir, part));
        seen.push(part);
        first
    });
    parts.join(":")
}

/// `path add [-a] DIR...`, `path rm DIR...`, `path list`, `path clean`.
pub fn path(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let current = shell.var("PATH").unwrap_or_default();
    let set = |shell: &mut Shell, value: String| {
        shell.vars.export("PATH", Some(&value));
        shell.path_cache.clear();
    };
    match args.get(1).map(String::as_str) {
        Some("add") => {
            let append = args.get(2).is_some_and(|flag| flag == "-a");
            let dirs: Vec<String> = args[if append { 3 } else { 2 }..]
                .iter()
                .map(|dir| home_dir(shell, dir))
                .collect();
            if dirs.is_empty() {
                return Err(usage(PATH_USAGE));
            }
            set(shell, path_with(&current, &dirs, append));
            Ok(0)
        }
        Some("rm") if args.len() > 2 => {
            let gone: Vec<String> = args[2..].iter().map(|dir| home_dir(shell, dir)).collect();
            let kept: Vec<&str> = current
                .split(':')
                .filter(|part| !gone.iter().any(|dir| same(dir, part)))
                .collect();
            let status = i32::from(kept.len() == current.split(':').count());
            set(shell, kept.join(":"));
            Ok(status)
        }
        Some("clean") => {
            let kept: Vec<String> = current
                .split(':')
                .filter(|part| !part.is_empty() && std::path::Path::new(part).is_dir())
                .map(str::to_owned)
                .collect();
            set(shell, path_with("", &kept, true));
            Ok(0)
        }
        None | Some("list") => {
            let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
            let mut seen: Vec<&str> = Vec::new();
            for part in current.split(':') {
                let note = match () {
                    _ if part.is_empty() => Note::Empty,
                    _ if seen.iter().any(|dir| same(dir, part)) => Note::Again,
                    _ if !std::path::Path::new(part).is_dir() => Note::Missing,
                    _ => Note::None,
                };
                seen.push(part);
                writeln!(io.stdout, "{}", path_line(part, note, &colors)).map_err(io_error)?;
            }
            Ok(0)
        }
        Some(_) => Err(usage(PATH_USAGE)),
    }
}

/// What `path list` says about an entry.
#[derive(Clone, Copy)]
enum Note {
    None,
    Empty,
    Again,
    Missing,
}

/// One line of `path list`. A repeat is greyed whole: it has no effect.
fn path_line(part: &str, note: Note, colors: &Colors) -> String {
    match note {
        Note::None => part.to_owned(),
        Note::Empty => format!(
            "{part}  {}",
            colors.paint(Role::Error, "(empty: the current directory)")
        ),
        Note::Again => colors.paint(Role::Muted, &format!("{part}  (again)")),
        Note::Missing => format!("{part}  {}", colors.paint(Role::Error, "(missing)")),
    }
}

/// `vared NAME`: the value of `NAME` in the line editor; Enter keeps the
/// edit, Ctrl+C leaves it as it was.
pub fn vared(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let [_, name] = args else {
        return Err(usage("usage: vared NAME"));
    };
    if shell.vars.is_readonly(name) {
        return Err(ShellError::new(
            "VAR_READONLY",
            format!("vared: {name}: readonly variable"),
        ));
    }
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        return Err(usage("vared: needs a terminal"));
    }
    let current = shell.var(name).unwrap_or_default();
    let Some(edited) = super::flow::edit_line(&format!("{name}="), &current) else {
        return Ok(1);
    };
    shell.vars.set(name, &edited);
    if name == "PATH" {
        shell.path_cache.clear();
    }
    Ok(0)
}

/// `env diff`: the exported variables added, changed or removed since the
/// shell started.
pub fn env_diff(shell: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let before: BTreeMap<String, String> = std::env::vars_os()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let now: BTreeMap<&str, &str> = shell
        .vars
        .exported()
        .filter(|(name, _)| !matches!(*name, "PWD" | "OLDPWD" | "SHLVL" | "_"))
        .collect();
    let colors = Colors::new(&*shell, io.tty() && crate::error::no_color_unset());
    let mut changed = false;
    for (name, value) in &now {
        let line = match before.get(*name) {
            None => diff_line(Diff::Added(value), name, &colors),
            Some(old) if old != value => diff_line(Diff::Changed(old, value), name, &colors),
            Some(_) => continue,
        };
        changed = true;
        writeln!(io.stdout, "{line}").map_err(io_error)?;
    }
    for name in before
        .keys()
        .filter(|name| !now.contains_key(name.as_str()))
    {
        if matches!(name.as_str(), "PWD" | "OLDPWD" | "SHLVL" | "_") {
            continue;
        }
        changed = true;
        let line = diff_line(Diff::Removed, name, &colors);
        writeln!(io.stdout, "{line}").map_err(io_error)?;
    }
    Ok(i32::from(!changed))
}

/// How an exported variable differs from the one the shell started with.
enum Diff<'a> {
    Added(&'a str),
    Changed(&'a str, &'a str),
    Removed,
}

/// One line of `env diff`. Values are never painted.
fn diff_line(diff: Diff, name: &str, colors: &Colors) -> String {
    let sign = |role, sign| colors.paint(role, sign);
    let shown = colors.paint(Role::Accent, name);
    match diff {
        Diff::Added(value) => format!("{} {shown}={value}", sign(Role::Ok, "+")),
        Diff::Changed(old, new) if name.ends_with("PATH") => format!(
            "{} {shown}: {}",
            sign(Role::Accent, "~"),
            list_change(old, new, colors)
        ),
        Diff::Changed(old, new) => format!(
            "{} {shown}={new}  {}",
            sign(Role::Accent, "~"),
            colors.paint(Role::Muted, &format!("(was {old})"))
        ),
        Diff::Removed => format!("{} {shown}", sign(Role::Error, "-")),
    }
}

/// What changed in a `:` list: `+dir` added, `-dir` removed.
fn list_change(old: &str, new: &str, colors: &Colors) -> String {
    let old: Vec<&str> = old.split(':').collect();
    let new: Vec<&str> = new.split(':').collect();
    let added = new
        .iter()
        .filter(|dir| !old.contains(dir))
        .map(|dir| colors.paint(Role::Ok, &format!("+{dir}")));
    let removed = old
        .iter()
        .filter(|dir| !new.contains(dir))
        .map(|dir| colors.paint(Role::Error, &format!("-{dir}")));
    let parts: Vec<String> = added.chain(removed).collect();
    match parts.is_empty() {
        true => "same directories, new order".to_owned(),
        false => parts.join(" "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(list: &[&str]) -> Vec<String> {
        list.iter().map(|dir| (*dir).to_owned()).collect()
    }

    #[test]
    fn path_add_never_writes_a_directory_twice() {
        assert_eq!(
            path_with("/usr/bin:/bin", &dirs(&["/opt/x"]), false),
            "/opt/x:/usr/bin:/bin"
        );
        assert_eq!(
            path_with("/opt/x:/usr/bin", &dirs(&["/opt/x"]), false),
            "/opt/x:/usr/bin"
        );
        assert_eq!(
            path_with("/usr/bin:/opt/x/", &dirs(&["/opt/x"]), false),
            "/opt/x:/usr/bin"
        );
        assert_eq!(path_with("/a:/b", &dirs(&["/a"]), true), "/b:/a");
        assert_eq!(path_with("/a:/b:/a::", &dirs(&["/c"]), true), "/a:/b:/c");
    }

    #[test]
    fn list_change_names_added_and_removed() {
        let plain = Colors::default();
        assert_eq!(list_change("/a:/b", "/c:/a", &plain), "+/c -/b");
        assert_eq!(
            list_change("/a:/b", "/b:/a", &plain),
            "same directories, new order"
        );
    }

    #[test]
    fn without_color_the_lines_are_plain_text() {
        let plain = Colors::default();
        assert_eq!(path_line("/a", Note::None, &plain), "/a");
        assert_eq!(path_line("/a", Note::Again, &plain), "/a  (again)");
        assert_eq!(path_line("/a", Note::Missing, &plain), "/a  (missing)");
        assert_eq!(
            path_line("", Note::Empty, &plain),
            "  (empty: the current directory)"
        );
        assert_eq!(diff_line(Diff::Added("1"), "A", &plain), "+ A=1");
        assert_eq!(
            diff_line(Diff::Changed("1", "2"), "A", &plain),
            "~ A=2  (was 1)"
        );
        assert_eq!(diff_line(Diff::Removed, "A", &plain), "- A");
        assert_eq!(
            diff_line(Diff::Changed("/y", "/x"), "PATH", &plain),
            "~ PATH: +/x -/y"
        );
    }

    #[test]
    fn color_marks_problems_and_changes() {
        let colors = Colors::fallback();
        let paint = |role, text| colors.paint(role, text);
        assert_eq!(
            path_line("/a", Note::Missing, &colors),
            format!("/a  {}", paint(Role::Error, "(missing)"))
        );
        assert_eq!(
            path_line("/a", Note::Again, &colors),
            paint(Role::Muted, "/a  (again)")
        );
        assert_eq!(
            diff_line(Diff::Added("1"), "A", &colors),
            format!("{} {}=1", paint(Role::Ok, "+"), paint(Role::Accent, "A"))
        );
        assert_eq!(
            list_change("/y", "/x", &colors),
            format!("{} {}", paint(Role::Ok, "+/x"), paint(Role::Error, "-/y"))
        );
    }
}
