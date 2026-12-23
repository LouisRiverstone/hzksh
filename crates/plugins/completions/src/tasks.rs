//! task (Taskfile) and just: the project's tasks with their descriptions,
//! read from the file in the current directory or a parent.

use std::path::{Path, PathBuf};

use hzksh_api::{Candidate, Completer, CompletionCtx, PluginError};

const TASKFILES: [&str; 6] = [
    "Taskfile.yml",
    "Taskfile.yaml",
    "taskfile.yml",
    "taskfile.yaml",
    "Taskfile.dist.yml",
    "Taskfile.dist.yaml",
];
const JUSTFILES: [&str; 3] = ["justfile", "Justfile", ".justfile"];

/// The first of `names` in `dir` or a parent.
fn find_up(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    dir.ancestors()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|path| path.is_file())
}

fn target(name: &str, description: Option<String>) -> Candidate {
    Candidate {
        value: name.to_owned(),
        description,
        icon: Some(hzksh_api::icons::KIND_TARGET),
    }
}

/// Tasks of a Taskfile: the keys under `tasks:`, with their `desc` (or
/// `summary`). Tasks marked `internal: true` are left out.
pub fn taskfile_tasks(text: &str) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    let mut in_tasks = false;
    let mut task_indent: Option<usize> = None;
    let mut hidden = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = line.len() - trimmed.len();
        if indent == 0 {
            in_tasks = trimmed.starts_with("tasks:");
            task_indent = None;
            continue;
        }
        if !in_tasks {
            continue;
        }
        let at_task = task_indent.is_none_or(|level| indent <= level);
        if at_task {
            let Some(name) = trimmed
                .strip_suffix(':')
                .or_else(|| trimmed.split_once(": ").map(|(n, _)| n))
            else {
                continue;
            };
            if hidden {
                found.pop();
            }
            hidden = false;
            task_indent = Some(indent);
            found.push(target(name.trim_matches(['"', '\'']), None));
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };
        let value = value.trim().trim_matches(['"', '\'']);
        match key.trim() {
            "desc" | "summary" if !value.is_empty() && value != "|" => {
                if let Some(last) = found.last_mut().filter(|last| last.description.is_none()) {
                    last.description = Some(value.to_owned());
                }
            }
            "internal" => hidden = value == "true",
            _ => {}
        }
    }
    if hidden {
        found.pop();
    }
    found
}

/// Recipes of a justfile, with the `# comment` above each as description.
/// Private ones (`_name`, `[private]`) and settings are left out.
pub fn just_recipes(text: &str) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    let mut comment: Option<String> = None;
    let mut private = false;
    for line in text.lines() {
        if let Some(text) = line.strip_prefix('#') {
            comment = Some(text.trim().to_owned()).filter(|text| !text.starts_with('!'));
            continue;
        }
        if line.starts_with('[') {
            private |= line.contains("private");
            if let Some(doc) = line.split("doc(").nth(1) {
                comment = doc.split(['"', '\'']).nth(1).map(str::to_owned);
            }
            continue;
        }
        let (above, was_private) = (comment.take(), std::mem::take(&mut private));
        if line.starts_with([' ', '\t']) || line.is_empty() {
            continue;
        }
        let head = line.split(':').next().unwrap_or_default();
        let rest = &line[head.len()..];
        if rest.is_empty() || rest.starts_with(":=") || rest.starts_with("=") {
            continue;
        }
        let mut words = head.split_whitespace();
        let Some(name) = words.next().map(|name| name.trim_start_matches('@')) else {
            continue;
        };
        let keyword = matches!(name, "set" | "alias" | "export" | "import" | "mod");
        let valid = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if keyword || !valid || name.starts_with('_') || was_private || head.contains(":=") {
            continue;
        }
        if found.iter().all(|recipe| recipe.value != name) {
            found.push(target(name, above.filter(|text| !text.is_empty())));
        }
    }
    found
}

pub struct Task;

impl Completer for Task {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') {
            return Ok(Vec::new());
        }
        let text = find_up(ctx.cwd, &TASKFILES).and_then(|file| std::fs::read_to_string(file).ok());
        Ok(text.map(|text| taskfile_tasks(&text)).unwrap_or_default())
    }
}

pub struct Just;

impl Completer for Just {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.current_word().starts_with('-') || ctx.current != 1 {
            return Ok(Vec::new());
        }
        let text = find_up(ctx.cwd, &JUSTFILES).and_then(|file| std::fs::read_to_string(file).ok());
        Ok(text.map(|text| just_recipes(&text)).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(found: &[Candidate]) -> Vec<(&str, Option<&str>)> {
        found
            .iter()
            .map(|c| (c.value.as_str(), c.description.as_deref()))
            .collect()
    }

    #[test]
    fn taskfile_keys_under_tasks() {
        let text = "\
version: '3'
vars:
  NAME: x
tasks:
  build:
    desc: Build the app
    cmds:
      - go build
  test:
    cmds: [go test ./...]
  setup:
    internal: true
    cmds: [echo]
  \"lint:fix\":
    summary: Fix lint
";
        assert_eq!(
            pairs(&taskfile_tasks(text)),
            [
                ("build", Some("Build the app")),
                ("test", None),
                ("lint:fix", Some("Fix lint"))
            ]
        );
    }

    #[test]
    fn justfile_recipes_with_comments() {
        let text = "\
set shell := [\"bash\", \"-c\"]
version := \"1.0\"

# Run the tests
test *args:
    cargo test {{args}}

[private]
helper:
    echo

_hidden:
    echo
@build target='release': test
    cargo build
alias b := build
";
        assert_eq!(
            pairs(&just_recipes(text)),
            [("test", Some("Run the tests")), ("build", None)]
        );
    }
}
