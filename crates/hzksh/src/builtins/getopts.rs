//! `getopts`: parses `-a -b value -cd` style options in scripts.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const GETOPTS_USAGE: &str = "GETOPTS_USAGE";

/// Where `getopts` stopped: `OPTIND` as it set it, and the position of the
/// next option letter inside that argument (0: start of a new argument).
#[derive(Debug, Default, Clone)]
pub struct Cursor {
    optind: usize,
    letter: usize,
    /// The argument `letter` counts into: another one starts over.
    arg: String,
}

/// What one call found.
enum Found {
    /// Option letter, with its argument when it takes one.
    Option(char, Option<String>),
    /// A letter not in the spec.
    Unknown(char),
    /// An option that takes an argument, at the end of the arguments.
    MissingArgument(char),
    /// No more options.
    End,
}

/// Finds the next option in `params`, moving `cursor` past it.
fn next(spec: &str, params: &[String], cursor: &mut Cursor) -> Found {
    let Some(arg) = params.get(cursor.optind - 1) else {
        return Found::End;
    };
    if cursor.letter == 0 {
        if arg == "--" {
            cursor.optind += 1;
            return Found::End;
        }
        if !arg.starts_with('-') || arg == "-" {
            return Found::End;
        }
        cursor.letter = 1;
    }
    let letters: Vec<char> = arg.chars().collect();
    let letter = letters[cursor.letter];
    cursor.letter += 1;
    let rest: String = letters[cursor.letter..].iter().collect();
    let at_end = rest.is_empty();
    cursor.arg.clone_from(arg);
    let advance = |cursor: &mut Cursor, by: usize| {
        cursor.optind += by;
        cursor.letter = 0;
    };
    let takes_argument = match spec.find(letter).filter(|_| letter != ':') {
        None => {
            if at_end {
                advance(cursor, 1);
            }
            return Found::Unknown(letter);
        }
        Some(index) => spec[index + letter.len_utf8()..].starts_with(':'),
    };
    if !takes_argument {
        if at_end {
            advance(cursor, 1);
        }
        return Found::Option(letter, None);
    }
    if !at_end {
        advance(cursor, 1);
        return Found::Option(letter, Some(rest));
    }
    match params.get(cursor.optind) {
        Some(value) => {
            let value = value.clone();
            advance(cursor, 2);
            Found::Option(letter, Some(value))
        }
        None => {
            advance(cursor, 1);
            Found::MissingArgument(letter)
        }
    }
}

/// `getopts optstring name [args...]`: sets `name` to the next option of
/// the positional parameters (or `args`), `OPTARG` to its argument and
/// advances `OPTIND`. Fails when there are no more options. A leading `:`
/// in `optstring` reports errors through `name` (`?` or `:`) instead of
/// printing them.
pub fn getopts(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let [_, spec, name, rest @ ..] = args else {
        return Err(ShellError::new(
            GETOPTS_USAGE,
            "getopts: usage: getopts optstring name [arg ...]",
        ));
    };
    let params = match rest.is_empty() {
        true => shell.positional.clone(),
        false => rest.to_vec(),
    };
    let silent = spec.starts_with(':');
    let spec = spec.trim_start_matches(':');
    let optind = shell
        .var("OPTIND")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    // A script that set OPTIND itself (`OPTIND=1`), or a cursor left inside
    // another argument, starts over.
    let assigned = std::mem::take(&mut shell.vars.optind_assigned);
    let same = !assigned
        && shell.getopts.optind == optind
        && params.get(optind - 1) == Some(&shell.getopts.arg);
    let mut cursor = match same {
        true => shell.getopts.clone(),
        false => Cursor {
            optind,
            ..Cursor::default()
        },
    };
    let found = next(spec, &params, &mut cursor);
    let mut status = 0;
    let mut optarg = None;
    let value = match found {
        Found::Option(letter, argument) => {
            optarg = argument;
            letter.to_string()
        }
        Found::Unknown(letter) if silent => {
            optarg = Some(letter.to_string());
            "?".to_owned()
        }
        Found::Unknown(letter) => {
            let line = format!("{}: illegal option -- {letter}\n", shell.arg0);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            "?".to_owned()
        }
        Found::MissingArgument(letter) if silent => {
            optarg = Some(letter.to_string());
            ":".to_owned()
        }
        Found::MissingArgument(letter) => {
            let line = format!("{}: option requires an argument -- {letter}\n", shell.arg0);
            io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
            "?".to_owned()
        }
        Found::End => {
            status = 1;
            "?".to_owned()
        }
    };
    shell.vars.set(name, &value);
    match optarg {
        Some(argument) => shell.vars.set("OPTARG", &argument),
        None => {
            shell.vars.unset("OPTARG");
        }
    }
    shell.vars.set("OPTIND", &cursor.optind.to_string());
    shell.vars.optind_assigned = false;
    shell.getopts = cursor;
    Ok(status)
}
