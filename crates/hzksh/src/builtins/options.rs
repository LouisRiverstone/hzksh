//! `set`: shell options and the positional parameters.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::builtins::core::quote;
use crate::exec::redirect::StdIo;
use crate::shell::{Options, Shell};

const SET_BAD_OPTION: &str = "SET_BAD_OPTION";

/// Long names of the options, for `-o name`.
const NAMED: [&str; 5] = ["errexit", "nounset", "xtrace", "pipefail", "noclobber"];

fn option<'a>(options: &'a mut Options, name: &str) -> Option<&'a mut bool> {
    match name {
        "errexit" | "e" => Some(&mut options.errexit),
        "nounset" | "u" => Some(&mut options.nounset),
        "xtrace" | "x" => Some(&mut options.xtrace),
        "pipefail" => Some(&mut options.pipefail),
        "noclobber" | "C" => Some(&mut options.noclobber),
        _ => None,
    }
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

/// `set [-+euxC] [-+o name] [--] [args...]`. With no arguments, lists the
/// variables; `-o` alone lists the options.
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
                return list_options(shell, io);
            };
            switch(&mut shell.options, name, on)?;
            consumed += 1;
        }
        rest = &rest[consumed..];
    }
    Ok(0)
}
