//! `hzksh doctor --script FILE`: the lines of a script that give another
//! result in posix mode (how sh and bash run it) than in the shell's own
//! mode, found by reading the script without running it.

use crate::ShellError;
use crate::parse::ast::{Command, Compound, Part, Program, SimpleCommand, Word};

/// One line that runs differently, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    /// From 1.
    pub line: usize,
    pub what: String,
    /// How to write it so both rules give the same result.
    pub fix: String,
}

/// Builtins whose effect on the shell is lost in a pipeline under sh rules,
/// where each command of a pipeline runs in a subshell.
const STATEFUL: [&str; 16] = [
    "read",
    "mapfile",
    "readarray",
    "cd",
    "export",
    "unset",
    "declare",
    "local",
    "typeset",
    "set",
    "shift",
    "alias",
    "eval",
    "source",
    ".",
    "readonly",
];

/// Special parameters that never split: numbers and flags.
const NEVER_SPLIT: [&str; 5] = ["#", "?", "$", "!", "-"];

/// The differences in `text`, by line. A syntax error is returned as is.
pub fn check(text: &str) -> Result<Vec<Difference>, ShellError> {
    let program = crate::parse::parse(text, &|_: &str| None)?;
    let mut found = Vec::new();
    program_differences(&program, &mut found);
    found.sort_by_key(|difference| difference.line);
    found.dedup();
    Ok(found)
}

fn program_differences(program: &Program, found: &mut Vec<Difference>) {
    for item in &program.items {
        let line = item.line + 1;
        let rest = item.and_or.rest.iter().map(|(_, pipeline)| pipeline);
        for pipeline in std::iter::once(&item.and_or.first).chain(rest) {
            let several = pipeline.commands.len() > 1;
            for command in &pipeline.commands {
                command_differences(command, line, several, found);
            }
        }
    }
}

fn command_differences(
    command: &Command,
    line: usize,
    in_pipeline: bool,
    found: &mut Vec<Difference>,
) {
    let compound = match command {
        Command::Simple(simple) => return simple_differences(simple, line, in_pipeline, found),
        Command::Function { body, .. } => return command_differences(body, line, false, found),
        Command::Compound(compound, _) => compound,
    };
    match compound {
        Compound::Group(body) | Compound::Subshell(body) | Compound::ArithFor { body, .. } => {
            program_differences(body, found);
        }
        Compound::If {
            branches,
            otherwise,
        } => {
            for (condition, body) in branches {
                program_differences(condition, found);
                program_differences(body, found);
            }
            if let Some(otherwise) = otherwise {
                program_differences(otherwise, found);
            }
        }
        Compound::For { words, body, .. } | Compound::Select { words, body, .. } => {
            for word in words.iter().flatten() {
                word_differences(word, line, found);
            }
            program_differences(body, found);
        }
        Compound::While {
            condition, body, ..
        } => {
            program_differences(condition, found);
            program_differences(body, found);
        }
        Compound::Case { arms, .. } => {
            for arm in arms {
                program_differences(&arm.body, found);
            }
        }
        Compound::Coproc { body, .. } => command_differences(body, line, false, found),
        Compound::Cond(_) | Compound::Arith(_) => {}
    }
}

fn simple_differences(
    simple: &SimpleCommand,
    line: usize,
    in_pipeline: bool,
    found: &mut Vec<Difference>,
) {
    let name = simple
        .words
        .first()
        .and_then(crate::parse::ast::literal_text);
    let mut note = |what: String, fix: &str| {
        found.push(Difference {
            line,
            what,
            fix: fix.to_owned(),
        })
    };
    if in_pipeline && simple.words.is_empty() {
        note(
            "an assignment in a pipeline runs in a subshell under sh: it is lost".to_owned(),
            "make the assignment before or after the pipeline",
        );
    }
    if let Some(name) = name.as_deref() {
        if in_pipeline && STATEFUL.contains(&name) {
            note(
                format!(
                    "`{name}` in a pipeline runs in a subshell under sh: what it changes is lost after the pipe"
                ),
                "feed it from a redirection instead of a pipe: `read x < <(cmd)` or `read x <<< \"$(cmd)\"`",
            );
        }
        if name == "echo" && echo_has_escapes(&simple.words[1..]) {
            note(
                "`echo` keeps `\\` as written under sh: use `printf` or `echo -e`".to_owned(),
                "`printf '%s\\n' ...` prints the text as is under both; `printf` with escapes in its format turns them into characters under both",
            );
        }
    }
    for word in &simple.words {
        word_differences(word, line, found);
    }
}

/// `echo` without `-e`/`-E` and a backslash in its text.
fn echo_has_escapes(args: &[Word]) -> bool {
    let flag = |word: &Word| {
        crate::parse::ast::literal_text(word).is_some_and(|text| {
            text.starts_with('-') && text[1..].chars().all(|c| "neE".contains(c))
        })
    };
    let flags: Vec<String> = args
        .iter()
        .take_while(|word| flag(word))
        .filter_map(crate::parse::ast::literal_text)
        .collect();
    if flags.iter().any(|text| text.contains(['e', 'E'])) {
        return false;
    }
    args.iter().flatten().any(|part| match part {
        Part::Lit(text) | Part::Quoted(text) => text.contains('\\'),
        _ => false,
    })
}

fn word_differences(word: &Word, line: usize, found: &mut Vec<Difference>) {
    for part in word {
        let Part::Var {
            name,
            op,
            quoted: false,
        } = part
        else {
            continue;
        };
        let (base, sub) = crate::parse::expand::split_subscript(name);
        let list = matches!(sub, Some("@" | "*")) || matches!(base, "@" | "*");
        let length = matches!(op, Some(crate::parse::ast::VarOp::Length));
        if list || length || NEVER_SPLIT.contains(&base) {
            continue;
        }
        found.push(Difference {
            line,
            what: format!("`${name}` without quotes is split into words and globbed under sh"),
            fix: format!(
                "\"${name}\" keeps it one word under both; for a list of words, use an array"
            ),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<(usize, String)> {
        check(text)
            .unwrap()
            .into_iter()
            .map(|difference| (difference.line, difference.what))
            .collect()
    }

    #[test]
    fn unquoted_variables_are_reported_once_per_line() {
        let found = lines("x='a b'\nprintf '%s' $x $x \"$x\" ${#x} $# $@\nfor i in $x; do :; done");
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].0, 2);
        assert!(found[0].1.contains("`$x`"));
        assert_eq!(found[1].0, 3);
    }

    #[test]
    fn echo_escapes_and_pipeline_builtins_are_reported() {
        let found = lines(
            "echo 'a\\tb'\necho -e 'a\\tb'\necho 1 | read x\nls | wc -l\nf() {\n  echo \"\\n\"\n}",
        );
        let at: Vec<usize> = found.iter().map(|(line, _)| *line).collect();
        assert_eq!(at, [1, 3, 6], "{found:?}");
        assert!(found[1].1.contains("`read`"));
    }

    #[test]
    fn a_clean_script_has_no_differences() {
        assert!(
            lines("x=\"$1\"\nprintf '%s\\n' \"$x\"\nwhile read -r l; do echo \"$l\"; done < f")
                .is_empty()
        );
    }
}
