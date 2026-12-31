//! `declare` / `typeset` and `readonly`: variable attributes.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::builtins::core::quote;
use crate::editor::highlight::paint_code;
use crate::exec::redirect::StdIo;
use crate::exec::{VAR_READONLY, assign_declaration, split_declaration};
use crate::shell::{Array, LetterCase, Shell, Var};

const DECLARE_BAD_OPTION: &str = "DECLARE_BAD_OPTION";

/// Attributes to turn on (`-x`) or off (`+x`); `None` leaves them as they are.
#[derive(Default)]
struct Change {
    exported: Option<bool>,
    readonly: Option<bool>,
    integer: Option<bool>,
    /// `-p`: print the declarations instead of changing anything.
    print: bool,
    /// `-F` / `-f`: list functions.
    functions: bool,
    /// `-g`: global even inside a function.
    global: bool,
    /// `-a` (`Some(false)`) or `-A` (`Some(true)`): an indexed or an
    /// associative array.
    array: Option<bool>,
    /// `-l` / `-u` (`Some(Some(..))`), or `+l` / `+u` (`Some(None)`).
    case: Option<Option<LetterCase>>,
    /// `-n`: a reference to another variable.
    reference: bool,
}

fn parse_flags<'a>(
    args: &'a [String],
    command: &str,
) -> Result<(Change, &'a [String]), ShellError> {
    let mut change = Change::default();
    let mut rest = args;
    while let Some(arg) = rest.first() {
        let on = match arg.chars().next() {
            Some('-') if arg.len() > 1 => true,
            Some('+') if arg.len() > 1 => false,
            _ => break,
        };
        rest = &rest[1..];
        if arg == "--" {
            break;
        }
        for flag in arg[1..].chars() {
            match flag {
                'x' => change.exported = Some(on),
                'r' if !on => {
                    let message = format!("{command}: cannot remove the readonly attribute");
                    return Err(ShellError::new(DECLARE_BAD_OPTION, message));
                }
                'r' => change.readonly = Some(true),
                'i' => change.integer = Some(on),
                'p' => change.print = true,
                'f' | 'F' => change.functions = true,
                'g' => change.global = true,
                'a' if on => change.array = Some(false),
                'A' if on => change.array = Some(true),
                'l' if on => change.case = Some(Some(LetterCase::Lower)),
                'u' if on => change.case = Some(Some(LetterCase::Upper)),
                'l' | 'u' => change.case = Some(None),
                'n' if on => change.reference = true,
                other => {
                    let message = format!("{command}: -{other}: unsupported option");
                    return Err(ShellError::new(DECLARE_BAD_OPTION, message));
                }
            }
        }
    }
    Ok((change, rest))
}

pub(crate) fn flags_of(var: &Var) -> String {
    let indexed = matches!(var.array, Some(Array::Indexed(_)));
    let assoc = matches!(var.array, Some(Array::Assoc(_)));
    let flags: String = [
        (indexed, 'a'),
        (assoc, 'A'),
        (var.integer, 'i'),
        (var.readonly, 'r'),
        (var.exported, 'x'),
        (var.case == Some(LetterCase::Lower), 'l'),
        (var.case == Some(LetterCase::Upper), 'u'),
        (var.reference, 'n'),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .map(|(_, flag)| *flag)
    .collect();
    match flags.is_empty() {
        true => "--".to_owned(),
        false => format!("-{flags}"),
    }
}

/// `declare -x name="value"` lines for the variables matching `keep`. A
/// name that is not set fails; `complain` names the builtin that says so
/// (`readonly -p` stays quiet, as in bash).
fn print_vars(
    shell: &Shell,
    names: &[String],
    keep: impl Fn(&Var) -> bool,
    complain: Option<&str>,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let mut status = 0;
    if !names.is_empty() {
        for name in names {
            let Some(var) = shell.vars.get_own(name) else {
                status = 1;
                if let Some(builtin) = complain {
                    let message = format!("{builtin}: {name}: not found");
                    let line = crate::error::line(&message, false);
                    io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                }
                continue;
            };
            writeln!(io.stdout, "declare {} {name}={}", flags_of(var), shown(var))
                .map_err(io_error)?;
        }
        return Ok(status);
    }
    let mut vars: Vec<_> = shell.vars.iter().filter(|(_, var)| keep(var)).collect();
    vars.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (name, var) in vars {
        writeln!(io.stdout, "declare {} {name}={}", flags_of(var), shown(var)).map_err(io_error)?;
    }
    Ok(status)
}

/// A variable's value as it is written back: `([0]=a [1]=b)` for arrays.
fn shown(var: &Var) -> String {
    let Some(array) = &var.array else {
        return double_quoted(&var.value);
    };
    let items: Vec<String> = array
        .keys()
        .into_iter()
        .zip(array.values())
        .map(|(key, value)| format!("[{}]={}", quote(&key), double_quoted(&value)))
        .collect();
    format!("({})", items.join(" "))
}

/// `value` in double quotes, the way bash shows it in `declare -p`, so
/// the two shells' output compares line by line and reads back with `eval`.
fn double_quoted(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Saves the outer value of `name` in the running function's frame, so it
/// comes back when the function returns (`declare` inside a function is
/// `local`).
fn make_local(shell: &mut Shell, name: &str) {
    let Some(frame) = shell.local_frames.last_mut() else {
        return;
    };
    if frame.iter().any(|(saved, _)| saved == name) {
        return;
    }
    let previous = shell.vars.unset(name);
    frame.push((name.to_owned(), previous));
}

fn declare_one(shell: &mut Shell, arg: &str, change: &Change) -> Result<(), ShellError> {
    let (name, value, append) = split_declaration(arg);
    // A readonly variable takes no local, no value and no new kind.
    let (base, _) = crate::parse::expand::split_subscript(name);
    let shadows = !change.global
        && shell
            .local_frames
            .last()
            .is_some_and(|frame| frame.iter().all(|(saved, _)| saved != base));
    let changes = value.is_some()
        || change.integer.is_some()
        || change.array.is_some()
        || change.case.is_some()
        || change.reference;
    if (shadows || changes) && shell.vars.is_readonly(base) {
        let message = format!("{base}: readonly variable");
        return Err(ShellError::new(VAR_READONLY, message));
    }
    if !change.global {
        make_local(shell, name);
    }
    if change.reference {
        shell.vars.set_reference(name, value);
        return Ok(());
    }
    let var = shell.vars.attributes(name);
    if let Some(case) = change.case {
        var.case = case;
    }
    if let Some(integer) = change.integer {
        var.integer = integer;
    }
    if let Some(exported) = change.exported {
        var.exported = exported;
    }
    if let Some(assoc) = change.array {
        shell.vars.declare_array(name, assoc);
    }
    if let Some(value) = value {
        assign_declaration(shell, name, value, append)?;
    }
    if change.readonly == Some(true) {
        shell.vars.attributes(name).readonly = true;
    }
    Ok(())
}

fn run(
    shell: &mut Shell,
    args: &[String],
    io: &mut StdIo,
    change: Change,
    names: &[String],
) -> Result<i32, ShellError> {
    if change.functions {
        let mut functions: Vec<&String> = shell.functions.keys().collect();
        functions.sort_unstable();
        // `-F`: names only; `-f`: the whole definition.
        let names_only = args
            .iter()
            .any(|arg| arg.starts_with('-') && arg.contains('F'));
        let mut status = 0;
        for name in names {
            if !shell.functions.contains_key(name) {
                status = 1;
            }
        }
        let color = io.tty() && shell.var("NO_COLOR").is_none();
        for name in functions
            .into_iter()
            .filter(|n| names.is_empty() || names.contains(n))
        {
            let text = match names_only {
                true => format!("declare -f {name}"),
                false => crate::parse::print::function(name, &shell.functions[name]),
            };
            let text = match color && !names_only {
                true => paint_code(&text, &crate::theme::current_theme()),
                false => text,
            };
            writeln!(io.stdout, "{text}").map_err(io_error)?;
        }
        return Ok(status);
    }
    let only_flags = change.exported.is_none()
        && change.readonly.is_none()
        && change.integer.is_none()
        && change.case.is_none()
        && !change.reference;
    if change.print || (names.is_empty() && only_flags) {
        let complain = (args[0] != "readonly").then_some(args[0].as_str());
        return print_vars(shell, names, |_| true, complain, io);
    }
    if names.is_empty() {
        let readonly = change.readonly == Some(true);
        let exported = change.exported == Some(true);
        let integer = change.integer == Some(true);
        let keep = |var: &Var| {
            (!readonly || var.readonly) && (!exported || var.exported) && (!integer || var.integer)
        };
        return print_vars(shell, names, keep, None, io);
    }
    let mut status = 0;
    for arg in names {
        if let Err(error) = declare_one(shell, arg, &change) {
            let line = crate::error::line(&format!("{}: {}", args[0], error.message), false);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            status = 1;
        }
    }
    Ok(status)
}

/// `declare` / `typeset [-irxpgF] [+ix] [name[=value]...]`. Inside a
/// function the names are local unless `-g` is given.
pub fn declare(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (change, names) = parse_flags(&args[1..], &args[0])?;
    run(shell, args, io, change, names)
}

/// `readonly [-p] [name[=value]...]`: global and read-only.
pub fn readonly(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (mut change, names) = parse_flags(&args[1..], "readonly")?;
    change.readonly = Some(true);
    change.global = true;
    if names.is_empty() {
        return print_vars(shell, &[], |var| var.readonly, None, io);
    }
    // As in bash, -p only lists when no name is given: `readonly -p X`
    // makes X read-only, set or not.
    change.print = false;
    run(shell, args, io, change, names)
}
