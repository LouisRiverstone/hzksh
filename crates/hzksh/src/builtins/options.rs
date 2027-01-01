//! `set`: shell options and the positional parameters. `shopt`: the
//! options of globbing and matching.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::builtins::core::quote;
use crate::exec::redirect::StdIo;
use crate::shell::{Options, Shell};

const SET_BAD_OPTION: &str = "SET_BAD_OPTION";

/// Long names of the options, for `-o name`.
const NAMED: [&str; 9] = [
    "errexit",
    "nounset",
    "xtrace",
    "pipefail",
    "noclobber",
    "noglob",
    "posix",
    "allexport",
    "errtrace",
];

fn option<'a>(options: &'a mut Options, name: &str) -> Option<&'a mut bool> {
    match name {
        "errexit" | "e" => Some(&mut options.errexit),
        "nounset" | "u" => Some(&mut options.nounset),
        "xtrace" | "x" => Some(&mut options.xtrace),
        "pipefail" => Some(&mut options.pipefail),
        "noclobber" | "C" => Some(&mut options.noclobber),
        "noglob" | "f" => Some(&mut options.noglob),
        "posix" => Some(&mut options.posix),
        "allexport" | "a" => Some(&mut options.allexport),
        "errtrace" | "E" => Some(&mut options.errtrace),
        _ => None,
    }
}

/// Turns a `set` option on or off by its letter or long name, as the
/// command line's `-e`/`-o name` do. `false` when the name is unknown.
pub fn set_option(options: &mut Options, name: &str, on: bool) -> bool {
    let Some(flag) = option(options, name) else {
        return false;
    };
    *flag = on;
    true
}

/// `[[ -o name ]]`: whether the `set -o` option of that long name is on.
pub fn is_on(options: &mut Options, name: &str) -> bool {
    NAMED.contains(&name) && option(options, name).is_some_and(|flag| *flag)
}

const SHOPT_BAD_OPTION: &str = "SHOPT_BAD_OPTION";

/// Names `shopt` knows. `extglob` and `globstar` are always on: they are
/// accepted so scripts that turn them on keep working.
const SHOPT: [&str; 8] = [
    "autocd",
    "dotglob",
    "extglob",
    "failglob",
    "globstar",
    "nocaseglob",
    "nocasematch",
    "nullglob",
];

/// The flag behind a `shopt` name; `None` for the always-on ones.
fn shopt_flag<'a>(options: &'a mut Options, name: &str) -> Option<&'a mut bool> {
    match name {
        "autocd" => Some(&mut options.autocd),
        "dotglob" => Some(&mut options.dotglob),
        "nocaseglob" => Some(&mut options.nocaseglob),
        "nocasematch" => Some(&mut options.nocasematch),
        "nullglob" => Some(&mut options.nullglob),
        "failglob" => Some(&mut options.failglob),
        _ => None,
    }
}

fn shopt_state(options: &mut Options, name: &str) -> bool {
    shopt_flag(options, name).is_none_or(|flag| *flag)
}

/// `shopt [-s|-u] [-q] [-p] [name...]`: turns options on (`-s`) or off
/// (`-u`), or prints them. `-q` only sets the status (0 when every name is
/// on).
pub fn shopt(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (mut set, mut quiet, mut print) = (None, false, false);
    let mut names = Vec::new();
    for arg in &args[1..] {
        match arg.as_str() {
            "-s" => set = Some(true),
            "-u" => set = Some(false),
            "-q" => quiet = true,
            "-p" => print = true,
            "-o" => {
                return Err(ShellError::new(
                    SHOPT_BAD_OPTION,
                    "shopt: -o: use set -o for these options",
                ));
            }
            name => names.push(name),
        }
    }
    for name in &names {
        if !SHOPT.contains(name) {
            let message = format!("shopt: {name}: unknown option");
            return Err(ShellError::new(SHOPT_BAD_OPTION, message));
        }
    }
    if let Some(on) = set {
        for name in &names {
            if let Some(flag) = shopt_flag(&mut shell.options, name) {
                *flag = on;
            }
            if !on && shopt_flag(&mut shell.options, name).is_none() {
                let message = format!("shopt: {name}: always on in hzksh");
                return Err(ShellError::new(SHOPT_BAD_OPTION, message));
            }
        }
        return Ok(0);
    }
    let listed: Vec<&str> = match names.is_empty() {
        true => SHOPT.to_vec(),
        false => names,
    };
    let mut all_on = true;
    for name in listed {
        let on = shopt_state(&mut shell.options, name);
        all_on &= on;
        if quiet {
            continue;
        }
        let line = match print {
            true => format!("shopt {} {name}", if on { "-s" } else { "-u" }),
            false => format!("{name:<16}{}", if on { "on" } else { "off" }),
        };
        writeln!(io.stdout, "{line}").map_err(io_error)?;
    }
    Ok(if all_on { 0 } else { 1 })
}

fn bad_option(name: &str) -> ShellError {
    let hint = match name {
        "vi" | "emacs" => format!(" (use [editor] mode = \"{name}\" in config.toml)"),
        _ => String::new(),
    };
    ShellError::new(SET_BAD_OPTION, format!("set: {name}: unknown option{hint}"))
}

fn switch(options: &mut Options, name: &str, on: bool) -> Result<(), ShellError> {
    let flag = option(options, name).ok_or_else(|| bad_option(name))?;
    *flag = on;
    Ok(())
}

fn list_variables(shell: &Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    let mut vars: Vec<_> = shell.vars.iter().collect();
    vars.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (name, var) in vars {
        writeln!(io.stdout, "{name}={}", quote(&var.value)).map_err(io_error)?;
    }
    Ok(0)
}

fn list_options(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    for name in NAMED {
        let on = option(&mut shell.options, name).is_some_and(|flag| *flag);
        let state = if on { "on" } else { "off" };
        writeln!(io.stdout, "{name:<12}{state}").map_err(io_error)?;
    }
    Ok(0)
}

/// `+o` alone: the `set` commands that put the options back as they are.
fn print_restore(shell: &mut Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    for name in NAMED {
        let on = option(&mut shell.options, name).is_some_and(|flag| *flag);
        let sign = if on { '-' } else { '+' };
        writeln!(io.stdout, "set {sign}o {name}").map_err(io_error)?;
    }
    Ok(0)
}

/// `set [-+aeEfuxC] [-+o name] [--] [args...]`. With no arguments, lists the
/// variables; `-o` alone lists the options and `+o` prints them as commands.
pub fn set(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() == 1 {
        return list_variables(shell, io);
    }
    let mut rest = &args[1..];
    while let Some(arg) = rest.first() {
        if arg == "--" {
            shell.positional = rest[1..].to_vec();
            return Ok(0);
        }
        let Some(on) = arg
            .chars()
            .next()
            .filter(|_| arg.len() > 1)
            .and_then(|sign| match sign {
                '-' => Some(true),
                '+' => Some(false),
                _ => None,
            })
        else {
            shell.positional = rest.to_vec();
            return Ok(0);
        };
        // `o` takes the next argument as an option name: `set -eo pipefail`.
        let mut consumed = 1;
        for flag in arg[1..].chars() {
            if flag != 'o' {
                switch(&mut shell.options, &flag.to_string(), on)?;
                continue;
            }
            let Some(name) = rest.get(consumed) else {
                return match on {
                    true => list_options(shell, io),
                    false => print_restore(shell, io),
                };
            };
            switch(&mut shell.options, name, on)?;
            consumed += 1;
        }
        rest = &rest[consumed..];
    }
    Ok(0)
}
