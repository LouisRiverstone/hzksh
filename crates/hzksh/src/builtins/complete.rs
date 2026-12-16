//! `complete`: simple completions for a command without writing a plugin.

use std::io::Write;

use super::{io_error, quote};
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::{CompleteSpec, Shell};

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new("BUILTIN_USAGE", format!("complete: {}", message.into()))
}

/// The line that defines `spec` for `name` again.
fn describe(name: &str, spec: &CompleteSpec) -> String {
    let mut line = String::from("complete");
    if !spec.words.is_empty() {
        line.push_str(" -W ");
        line.push_str(&quote(&spec.words.join(" ")));
    }
    if spec.dirs {
        line.push_str(" -d");
    }
    if spec.files {
        line.push_str(" -f");
    }
    format!("{line} {}", quote(name))
}

/// `complete [-W words] [-d] [-f] name...` sets what Tab offers after
/// `name`: the words, directories, files. `complete -r name...` removes
/// it, `complete [-p] [name...]` prints the definitions.
pub fn complete(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut spec = CompleteSpec::default();
    let (mut remove, mut print) = (false, false);
    let mut rest = args[1..].iter();
    let mut names: Vec<&String> = Vec::new();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-W" => {
                let words = rest.next().ok_or_else(|| usage("-W: missing word list"))?;
                spec.words
                    .extend(words.split_whitespace().map(str::to_owned));
            }
            "-d" => spec.dirs = true,
            "-f" => spec.files = true,
            "-r" => remove = true,
            "-p" => print = true,
            flag if flag.starts_with('-') && flag.len() > 1 => {
                return Err(usage(format!("{flag}: unsupported option")));
            }
            _ => names.push(arg),
        }
    }
    if remove {
        let all = names.is_empty();
        shell
            .completions
            .retain(|name, _| !all && !names.contains(&name));
        return Ok(0);
    }
    let defines = !spec.words.is_empty() || spec.dirs || spec.files;
    if print || !defines {
        let mut listed: Vec<(&String, &CompleteSpec)> = shell
            .completions
            .iter()
            .filter(|(name, _)| names.is_empty() || names.contains(name))
            .collect();
        listed.sort_by(|a, b| a.0.cmp(b.0));
        for (name, spec) in &listed {
            writeln!(io.stdout, "{}", describe(name, spec)).map_err(io_error)?;
        }
        return Ok(i32::from(!names.is_empty() && listed.len() < names.len()));
    }
    if names.is_empty() {
        return Err(usage("missing command name"));
    }
    for name in names {
        shell.completions.insert(name.clone(), spec.clone());
    }
    Ok(0)
}
