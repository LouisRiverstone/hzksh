//! `cheat [COMMAND]`: practical examples of common commands, built in and
//! translated, plus your `snip` snippets for the command and your own
//! files in `~/.config/hzksh/cheats/`. At a terminal they come in a
//! picker and Enter puts the chosen one in the next line to edit; piped,
//! they are printed. The examples are read from the binary only when
//! `cheat` runs.

use std::io::Write;
use std::path::Path;

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

/// `# command` lines, then `example<TAB>description` lines.
const ENGLISH: &str = include_str!("../../assets/cheats/en.txt");

/// The same `# command` lines, then one translated description a line in
/// the order of [`ENGLISH`]: the examples themselves are not repeated.
fn translation(code: &str) -> Option<&'static str> {
    match code {
        "pt_BR" => Some(include_str!("../../assets/cheats/pt_BR.txt")),
        "es" => Some(include_str!("../../assets/cheats/es.txt")),
        "fr" => Some(include_str!("../../assets/cheats/fr.txt")),
        "de" => Some(include_str!("../../assets/cheats/de.txt")),
        "it" => Some(include_str!("../../assets/cheats/it.txt")),
        "ja" => Some(include_str!("../../assets/cheats/ja.txt")),
        "zh_CN" => Some(include_str!("../../assets/cheats/zh_CN.txt")),
        _ => None,
    }
}

/// Where an example comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    BuiltIn,
    Yours,
    Snippet,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Example {
    /// The command it is filed under: `tar`, `docker compose`.
    pub command: String,
    pub line: String,
    pub description: String,
    pub source: Source,
}

/// An example line: `example<TAB>description` or `example  # description`.
fn split_example(line: &str) -> (String, String) {
    if let Some((example, description)) = line.split_once('\t') {
        return (example.trim().to_owned(), description.trim().to_owned());
    }
    match line.rfind(" # ") {
        Some(at) => (
            line[..at].trim().to_owned(),
            line[at + 3..].trim().to_owned(),
        ),
        None => (line.trim().to_owned(), String::new()),
    }
}

/// The examples of a cheat file; lines before any `# command` go under
/// `default`.
pub fn parse(text: &str, default: &str, source: Source) -> Vec<Example> {
    let mut command = default.to_owned();
    let mut found = Vec::new();
    for line in text.lines() {
        let line = line.trim_end();
        if let Some(name) = line.strip_prefix("# ") {
            command = name.trim().to_owned();
            continue;
        }
        if line.trim().is_empty() || command.is_empty() {
            continue;
        }
        let (example, description) = split_example(line);
        found.push(Example {
            command: command.clone(),
            line: example,
            description,
            source,
        });
    }
    found
}

/// The built-in examples with the descriptions of language `code`.
pub fn built_in(code: Option<&str>) -> Vec<Example> {
    let mut examples = parse(ENGLISH, "", Source::BuiltIn);
    let Some(text) = code.and_then(translation) else {
        return examples;
    };
    let descriptions = text
        .lines()
        .filter(|line| !line.starts_with("# ") && !line.trim().is_empty());
    for (example, description) in examples.iter_mut().zip(descriptions) {
        example.description = description.trim().to_owned();
    }
    examples
}

/// Your cheat files: each one's examples, filed under its name until a
/// `# command` line says otherwise.
fn yours(dir: &Path) -> Vec<Example> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    files.sort();
    let mut found = Vec::new();
    for path in files {
        // A cheat file is a few lines; a big one is not one.
        let small = std::fs::metadata(&path).is_ok_and(|meta| meta.len() <= 256 * 1024);
        let Some(text) = small.then(|| std::fs::read_to_string(&path).ok()).flatten() else {
            continue;
        };
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.extend(parse(&text, &name, Source::Yours));
    }
    found
}

/// The first word of a command line, past `sudo`.
fn program(line: &str) -> &str {
    let mut words = line.split_whitespace();
    match words.next() {
        Some("sudo") => words.next().unwrap_or_default(),
        Some(word) => word,
        None => "",
    }
}

/// Whether `example` is one for `query` (`docker` takes `docker compose`).
fn matches(example: &Example, query: &str) -> bool {
    example.command == query
        || example
            .command
            .strip_prefix(query)
            .is_some_and(|rest| rest.starts_with(' '))
}

fn everything(shell: &Shell) -> Vec<Example> {
    let code = crate::i18n::current().map(|catalog| catalog.code);
    let mut examples = Vec::new();
    if let Some(dir) = crate::config::config_dir(&|name| shell.var(name)) {
        examples.extend(yours(&dir.join("cheats")));
    }
    let snippets = super::snip::all(shell).unwrap_or_default();
    for (name, template, _) in snippets {
        let line = crate::snippets::Template::parse(&template).text();
        examples.push(Example {
            command: program(&line).to_owned(),
            line,
            description: format!("snip {name}"),
            source: Source::Snippet,
        });
    }
    examples.extend(built_in(code));
    examples
}

pub fn cheat(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = hzksh_api::Shell::var(shell, "PATH").unwrap_or_default();
    // Options are another `cheat`'s, the program of that name.
    let foreign = args[1..].iter().any(|arg| arg.starts_with('-'));
    if foreign {
        let Some(program) = hzksh_api::find_program(&path, "cheat") else {
            return Err(ShellError::new(
                "BUILTIN_USAGE",
                tr("usage: cheat [COMMAND]").into_owned(),
            ));
        };
        let mut line = super::quote(&program.to_string_lossy());
        for arg in &args[1..] {
            line.push(' ');
            line.push_str(&super::quote(arg));
        }
        return Ok(crate::exec::run_line(shell, &line));
    }
    let query = args[1..].join(" ");
    let mut examples = everything(shell);
    if !query.is_empty() {
        examples.retain(|example| matches(example, &query));
        if examples.is_empty() {
            let text = format!(
                "cheat: no examples for {query}; yours go in ~/.config/hzksh/cheats/{query}"
            );
            writeln!(io.stderr, "{}", tr(&text)).map_err(io_error)?;
            return Ok(1);
        }
    }
    if !crate::picker::at_terminal(io) {
        return print(&examples, query.is_empty(), io);
    }
    let items = examples
        .iter()
        .map(|example| {
            let tag = match example.source {
                Source::BuiltIn => String::new(),
                Source::Yours => format!("  ({})", tr("yours")),
                Source::Snippet => String::new(),
            };
            hzksh_api::PickItem {
                value: example.line.clone(),
                detail: format!("{}{tag}", example.description),
                tags: 0,
            }
        })
        .collect();
    let title = match query.is_empty() {
        true => "cheat".to_owned(),
        false => format!("cheat {query}"),
    };
    let pick = hzksh_api::Pick {
        title,
        items,
        ..hzksh_api::Pick::default()
    };
    let chosen = crate::picker::run(pick, &shell.cwd).and_then(|values| values.into_iter().next());
    let Some(line) = chosen else {
        return Ok(1);
    };
    shell.next_line = Some(line);
    Ok(0)
}

/// Piped: the examples as `example  # description`, under their command;
/// without a command, only the commands' names.
fn print(examples: &[Example], names_only: bool, io: &mut StdIo) -> Result<i32, ShellError> {
    let mut out = String::new();
    let mut last = "";
    for example in examples {
        if names_only {
            if !out.lines().any(|line| line == example.command) {
                out.push_str(&example.command);
                out.push('\n');
            }
            continue;
        }
        if example.command != last {
            out.push_str(&format!("# {}\n", example.command));
            last = &example.command;
        }
        match example.description.is_empty() {
            true => out.push_str(&format!("{}\n", example.line)),
            false => out.push_str(&format!("{}  # {}\n", example.line, example.description)),
        }
    }
    io.stdout.write_all(out.as_bytes()).map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_translation_has_the_commands_and_one_line_per_example() {
        let english = built_in(None);
        assert!(english.len() > 250, "{}", english.len());
        let commands: std::collections::BTreeSet<&str> = english
            .iter()
            .map(|example| example.command.as_str())
            .collect();
        assert!(commands.len() >= 100, "{}", commands.len());
        assert!(
            english
                .iter()
                .all(|e| !e.line.is_empty() && !e.description.is_empty())
        );
        let headers = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|l| l.starts_with("# "))
                .map(str::to_owned)
                .collect()
        };
        let lines = |text: &str| {
            text.lines()
                .filter(|l| !l.starts_with("# ") && !l.trim().is_empty())
                .count()
        };
        for code in ["pt_BR", "es", "fr", "de", "it", "ja", "zh_CN"] {
            let text = translation(code).unwrap();
            assert_eq!(headers(text), headers(ENGLISH), "{code}");
            // Section by section, so a missing line is found where it is.
            let sections = |text: &str| -> Vec<usize> { text.split("\n# ").map(lines).collect() };
            assert_eq!(sections(text), sections(ENGLISH), "{code}");
            assert!(!text.contains('\t'), "{code}: only descriptions");
            let translated = built_in(Some(code));
            assert_eq!(translated.len(), english.len(), "{code}");
            assert_eq!(translated[0].line, english[0].line);
        }
        let pt = built_in(Some("pt_BR"));
        let tar: Vec<&Example> = pt.iter().filter(|e| e.command == "tar").collect();
        assert_eq!(tar[0].line, "tar -czf archive.tar.gz dir/");
        assert_eq!(tar[0].description, "cria um .tar.gz de uma pasta");
    }

    #[test]
    fn your_files_take_tabs_or_hash_comments_and_headings() {
        let found = parse(
            "kubectl get ns  # the namespaces\n\n# helm\nhelm list -A\thelm releases\nhelm repo up\n",
            "kubectl",
            Source::Yours,
        );
        let got: Vec<(&str, &str, &str)> = found
            .iter()
            .map(|e| (e.command.as_str(), e.line.as_str(), e.description.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("kubectl", "kubectl get ns", "the namespaces"),
                ("helm", "helm list -A", "helm releases"),
                ("helm", "helm repo up", ""),
            ]
        );
        let compose = Example {
            command: "docker compose".into(),
            line: String::new(),
            description: String::new(),
            source: Source::BuiltIn,
        };
        assert!(matches(&compose, "docker") && matches(&compose, "docker compose"));
        assert!(!matches(&compose, "dock"));
        assert_eq!(program("sudo apt update"), "apt");
    }
}
