//! `hzksh lint` and `hzksh fmt`: reading scripts without running them.

use std::path::Path;

use crate::ShellError;
use crate::i18n::tr;

const LINT_FOUND: &str = "LINT_FOUND";
const FMT_WOULD_CHANGE: &str = "FMT_WOULD_CHANGE";

fn usage(message: &str, usage: &str) -> ShellError {
    ShellError::new("USAGE", format!("{message}\n{usage}"))
}

fn read(file: &Path) -> Result<String, ShellError> {
    std::fs::read_to_string(file)
        .map_err(|error| ShellError::new("USAGE", format!("{}: {error}", file.display())))
}

/// The line a syntax error points at, from its message.
fn error_line(error: &ShellError) -> Option<usize> {
    let after = error.message.split("line ").nth(1)?;
    after
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// What `lint` prints for one file, and how many notes it holds.
pub fn lint_report(file: &Path, text: &str) -> (String, usize) {
    let shown = file.display();
    let differences = match crate::posix_check::check(text) {
        Ok(differences) => differences,
        Err(error) => {
            let at = error_line(&error)
                .map(|line| format!(":{line}"))
                .unwrap_or_default();
            return (format!("{shown}{at}: {}\n", error.message), 1);
        }
    };
    let mut out = String::new();
    let mode = match crate::rc::wants_posix(file) {
        true => tr("it runs with sh rules (its first line names sh or bash)"),
        false => tr(
            "it runs with hzksh rules; `#!/bin/sh`, `#!/bin/bash` or `hzksh --posix` give it sh rules",
        ),
    };
    out.push_str(&format!("{shown}: {mode}\n"));
    if differences.is_empty() {
        out.push_str(&format!(
            "✓ {}\n",
            tr("no line gives another result under the other rules")
        ));
    }
    for difference in &differences {
        out.push_str(&format!(
            "{shown}:{}: {}\n    {} {}\n",
            difference.line,
            tr(&difference.what),
            tr("fix:"),
            tr(&difference.fix)
        ));
    }
    (out, differences.len())
}

/// `hzksh lint FILE...`: the lines that run differently under sh rules
/// than under hzksh's, each with the way to write it for both. Exits 1
/// when there is any.
pub fn lint(args: &[String]) -> Result<(), ShellError> {
    const USAGE: &str = "usage: hzksh lint FILE...";
    if args.is_empty() {
        return Err(usage("missing file", USAGE));
    }
    let mut total = 0;
    for file in args {
        if file.starts_with('-') {
            return Err(usage(&format!("unknown option {file}"), USAGE));
        }
        let path = Path::new(file);
        let (report, notes) = lint_report(path, &read(path)?);
        print!("{report}");
        total += notes;
    }
    match total {
        0 => Ok(()),
        _ => Err(ShellError::new(LINT_FOUND, String::new())),
    }
}

/// `hzksh fmt [-w | --check] FILE...`: prints the script reindented;
/// `-w` writes it back, `--check` only says which files would change.
pub fn fmt(args: &[String]) -> Result<(), ShellError> {
    const USAGE: &str = "usage: hzksh fmt [-w | --check] FILE...";
    let write = args.iter().any(|arg| arg == "-w" || arg == "--write");
    let check = args.iter().any(|arg| arg == "--check");
    let files: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    if let Some(unknown) = args
        .iter()
        .find(|arg| arg.starts_with('-') && !matches!(arg.as_str(), "-w" | "--write" | "--check"))
    {
        return Err(usage(&format!("unknown option {unknown}"), USAGE));
    }
    if files.is_empty() {
        return Err(usage("missing file", USAGE));
    }
    let mut would_change = Vec::new();
    for file in files {
        let path = Path::new(file);
        let text = read(path)?;
        let formatted = crate::fmt::format(&text).map_err(|error| {
            ShellError::new(error.code, format!("{file}: {}", tr(&error.message)))
        })?;
        let changed = formatted != text;
        match (write, check) {
            (_, true) => {
                if changed {
                    println!("{file}");
                    would_change.push(file.clone());
                }
            }
            (true, _) => {
                if changed {
                    std::fs::write(path, &formatted)
                        .map_err(|error| ShellError::new("USAGE", format!("{file}: {error}")))?;
                    eprintln!("{}", tr(&format!("hzksh: reindented {file}")));
                }
            }
            _ => print!("{formatted}"),
        }
    }
    match would_change.is_empty() {
        true => Ok(()),
        false => Err(ShellError::new(FMT_WOULD_CHANGE, String::new())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_comes_with_its_fix() {
        let (report, notes) = lint_report(Path::new("s.sh"), "x='a b'\nprintf '%s' $x\n");
        assert_eq!(notes, 1);
        assert!(report.contains("s.sh:2: `$x` without quotes"), "{report}");
        assert!(report.contains("\"$x\" keeps it one word"), "{report}");
        assert!(report.contains("    fix: "), "{report}");
    }

    #[test]
    fn a_syntax_error_names_its_line() {
        let (report, notes) = lint_report(Path::new("s.sh"), "echo a\nif true; then\n");
        assert_eq!(notes, 1);
        assert!(report.starts_with("s.sh"), "{report}");
    }
}
