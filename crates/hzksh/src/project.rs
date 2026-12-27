//! `.hzksh.toml` in a project: aliases, abbreviations, variables and extra
//! prompt segments that hold while the shell is inside the project, and are
//! undone on leaving it. The first time a project is entered the shell
//! asks, and "always" and "never" go in the same list `dotenv` keeps.
//!
//! ```toml
//! [aliases]
//! ct = "cargo test"
//! [abbr]
//! gb = "git branch"
//! [env]
//! RUST_LOG = "debug"
//! [prompt]
//! right = ["rust"]
//! ```

use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use toml::Value;

use crate::ShellError;
use crate::shell::Shell;

pub const FILE: &str = ".hzksh.toml";

pub(crate) const PROJECT_CONFIG_INVALID: &str = "PROJECT_CONFIG_INVALID";

/// What was there before the project changed it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Before {
    Alias(String, Option<String>),
    Abbr(String, Option<String>),
    /// The value and whether it was exported.
    Var(String, Option<(String, bool)>),
}

/// The project the shell is in.
#[derive(Debug, Default)]
pub struct Projects {
    /// The directory the last check was made for.
    checked: Option<PathBuf>,
    /// The project in use: its directory and what to undo.
    active: Option<(PathBuf, Vec<Before>)>,
    /// Extra prompt segments, left and right.
    pub left: Vec<String>,
    pub right: Vec<String>,
    /// The project's `[snippets]`.
    pub snippets: Vec<(String, String)>,
    /// Answers given this session ("yes" or "no" to one project).
    answered: HashMap<PathBuf, bool>,
}

/// The directory holding the nearest `.hzksh.toml`, from `cwd` up.
fn find(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(FILE).is_file())
        .map(Path::to_path_buf)
}

/// What a `.hzksh.toml` sets.
#[derive(Debug, Default, PartialEq)]
pub struct Settings {
    pub aliases: Vec<(String, String)>,
    pub abbreviations: Vec<(String, String)>,
    pub env: Vec<(String, String)>,
    pub left: Vec<String>,
    pub right: Vec<String>,
    /// `[snippets]`: name and template, offered by Alt+S with the saved ones.
    pub snippets: Vec<(String, String)>,
}

fn pairs(table: &toml::Table, section: &str) -> Vec<(String, String)> {
    let Some(entries) = table.get(section).and_then(Value::as_table) else {
        return Vec::new();
    };
    let mut pairs: Vec<(String, String)> = entries
        .iter()
        .filter_map(|(name, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                Value::Integer(_) | Value::Float(_) | Value::Boolean(_) => value.to_string(),
                _ => return None,
            };
            Some((name.clone(), text))
        })
        .collect();
    pairs.sort_unstable();
    pairs
}

fn names(table: &toml::Table, key: &str) -> Vec<String> {
    table
        .get("prompt")
        .and_then(|prompt| prompt.get(key))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Reads the settings of a `.hzksh.toml`'s `text`; `file` names it in
/// errors.
pub fn parse(text: &str, file: &str) -> Result<Settings, ShellError> {
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        let why = crate::config_check::explain_syntax(text, &error);
        let why = why.lines().next().unwrap_or_default().to_owned();
        ShellError::new(PROJECT_CONFIG_INVALID, format!("{file}{why}"))
    })?;
    let valid = |name: &String| crate::parse::is_valid_name(name);
    Ok(Settings {
        aliases: pairs(&table, "aliases"),
        abbreviations: pairs(&table, "abbr"),
        env: pairs(&table, "env")
            .into_iter()
            .filter(|(name, _)| valid(name))
            .collect(),
        left: names(&table, "left"),
        right: names(&table, "right"),
        snippets: pairs(&table, "snippets"),
    })
}

/// The answer to "use this file?", and whether to keep it for good
/// ("always", "never"). `None` when nobody can answer (not a terminal).
fn ask(file: &Path) -> Option<(bool, bool)> {
    if !std::io::stdin().is_terminal() {
        return None;
    }
    let question = format!(
        "hzksh: use {} (aliases, variables)? [y]es [n]o [a]lways ne[v]er ",
        file.display()
    );
    eprint!("{}", crate::i18n::tr(&question));
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).ok()?;
    Some(match line.trim().to_lowercase().as_str() {
        "y" | "yes" => (true, false),
        "a" | "always" => (true, true),
        "v" | "never" => (false, true),
        _ => (false, false),
    })
}

fn keep(file: &Path, dir: &Path, answer: bool) -> std::io::Result<()> {
    // A line break in the name would write lines about other folders.
    if dir.to_string_lossy().contains(['\n', '\r']) {
        return Ok(());
    }
    let word = match answer {
        true => "allow",
        false => "deny",
    };
    let mut out = hzksh_api::paths::open_private(file, true)?;
    writeln!(out, "{word} {}", dir.display())
}

/// The file with the directories answered "always" (`allow`) or "never"
/// (`deny`), shared with `dotenv`.
fn trust_file(shell: &Shell) -> Option<PathBuf> {
    let data = hzksh_api::paths::data_home(&|name| shell.var(name))?;
    Some(data.join("hzksh/dotenv"))
}

/// The last answer kept for `dir`.
pub fn trusted(text: &str, dir: &Path) -> Option<bool> {
    let dir = dir.to_string_lossy();
    text.lines()
        .rev()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, path)| *path == dir)
        .find_map(|(word, _)| match word {
            "allow" => Some(true),
            "deny" => Some(false),
            _ => None,
        })
}

fn allowed(shell: &mut Shell, dir: &Path) -> bool {
    if let Some(answer) = shell.projects.answered.get(dir) {
        return *answer;
    }
    let file = trust_file(shell);
    let kept = file
        .as_ref()
        .and_then(|file| std::fs::read_to_string(file).ok())
        .and_then(|text| trusted(&text, dir));
    if let Some(answer) = kept {
        return answer;
    }
    let Some((answer, for_good)) = ask(&dir.join(FILE)) else {
        return false;
    };
    if let Some(file) = file.filter(|_| for_good) {
        let _ = keep(&file, dir, answer);
    }
    shell.projects.answered.insert(dir.to_path_buf(), answer);
    answer
}

fn apply(shell: &mut Shell, settings: Settings) -> Vec<Before> {
    let mut before = Vec::new();
    for (name, value) in settings.aliases {
        before.push(Before::Alias(
            name.clone(),
            shell.aliases.get(&name).cloned(),
        ));
        shell.aliases.insert(name, value);
    }
    for (name, value) in settings.abbreviations {
        before.push(Before::Abbr(
            name.clone(),
            shell.abbreviations.get(&name).cloned(),
        ));
        shell.abbreviations.insert(name, value);
    }
    for (name, value) in settings.env {
        before.extend(export(shell, &name, &value));
    }
    shell.projects.left = settings.left;
    shell.projects.right = settings.right;
    shell.projects.snippets = settings.snippets;
    before
}

/// Exports `name=value`, returning what to put back; `None` when the
/// variable is read-only and stays as it is.
pub(crate) fn export(shell: &mut Shell, name: &str, value: &str) -> Option<Before> {
    if shell.vars.is_readonly(name) {
        return None;
    }
    let old = shell
        .vars
        .get_var(name)
        .map(|var| (var.value.clone(), var.exported));
    shell.vars.export(name, Some(value));
    Some(Before::Var(name.to_owned(), old))
}

fn undo(shell: &mut Shell, before: Vec<Before>) {
    restore(shell, before);
    shell.projects.left.clear();
    shell.projects.right.clear();
    shell.projects.snippets.clear();
}

/// Puts back what `before` holds, the last change first.
pub(crate) fn restore(shell: &mut Shell, before: Vec<Before>) {
    for change in before.into_iter().rev() {
        match change {
            Before::Alias(name, Some(value)) => {
                shell.aliases.insert(name, value);
            }
            Before::Alias(name, None) => {
                shell.aliases.remove(&name);
            }
            Before::Abbr(name, Some(value)) => {
                shell.abbreviations.insert(name, value);
            }
            Before::Abbr(name, None) => {
                shell.abbreviations.remove(&name);
            }
            Before::Var(name, Some((value, true))) => shell.vars.export(&name, Some(&value)),
            Before::Var(name, Some((value, false))) => {
                shell.vars.unset(&name);
                shell.vars.set(&name, &value);
            }
            Before::Var(name, None) => {
                shell.vars.unset(&name);
            }
        }
    }
}

/// Called before each prompt: on entering a project its `.hzksh.toml`
/// applies, on leaving it is undone. Nothing is read while the directory
/// stays the same.
pub fn update(shell: &mut Shell) {
    if shell.projects.checked.as_deref() == Some(shell.cwd.as_path()) {
        return;
    }
    shell.projects.checked = Some(shell.cwd.clone());
    let found = find(&shell.cwd);
    let current = shell.projects.active.as_ref().map(|(dir, _)| dir.clone());
    if found == current {
        return;
    }
    if let Some((_, before)) = shell.projects.active.take() {
        undo(shell, before);
    }
    let Some(dir) = found else {
        return;
    };
    if !allowed(shell, &dir) {
        return;
    }
    let file = dir.join(FILE);
    let home = shell.var("HOME").map(PathBuf::from);
    let shown = crate::config_check::tilde(&file, home.as_deref());
    let settings = std::fs::read_to_string(&file)
        .map_err(|error| ShellError::new(PROJECT_CONFIG_INVALID, format!("{shown}: {error}")))
        .and_then(|text| parse(&text, &shown));
    match settings {
        Ok(settings) => {
            let before = apply(shell, settings);
            shell.projects.active = Some((dir, before));
        }
        Err(error) => error.print(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_read_by_section() {
        let text = "[aliases]\nt = \"cargo test\"\n[abbr]\ngb = \"git branch\"\n\
                    [env]\nRUST_LOG = \"debug\"\nLEVEL = 3\n\"bad name\" = \"x\"\n\
                    [prompt]\nright = [\"rust\"]\n[snippets]\nm = \"migrate {{dir:up}}\"\n";
        let settings = parse(text, "p").unwrap();
        assert_eq!(settings.aliases, [("t".into(), "cargo test".into())]);
        assert_eq!(settings.abbreviations, [("gb".into(), "git branch".into())]);
        assert_eq!(
            settings.env,
            [
                ("LEVEL".into(), "3".into()),
                ("RUST_LOG".into(), "debug".into())
            ]
        );
        assert_eq!(settings.right, ["rust"]);
        assert_eq!(
            settings.snippets,
            [("m".into(), "migrate {{dir:up}}".into())]
        );
        assert!(parse("[aliases\n", "p").is_err());
    }

    #[test]
    fn entering_applies_and_leaving_undoes() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-project-{}", std::process::id())),
        );
        let project = root.join("p");
        std::fs::create_dir_all(project.join("sub")).unwrap();
        std::fs::write(
            project.join(FILE),
            "[aliases]\nll = \"ls -l\"\n[env]\nPROJ = \"on\"\nKEEP = \"new\"\n",
        )
        .unwrap();
        let mut shell = Shell::new(crate::shell::Vars::default(), root.to_path_buf());
        shell.vars.set("KEEP", "old");
        shell.aliases.insert("ll".into(), "ls -la".into());
        shell.projects.answered.insert(project.clone(), true);
        shell.cwd = project.join("sub");
        update(&mut shell);
        assert_eq!(shell.aliases["ll"], "ls -l");
        assert_eq!(shell.var("PROJ").as_deref(), Some("on"));
        assert_eq!(shell.var("KEEP").as_deref(), Some("new"));
        shell.cwd = root.to_path_buf();
        update(&mut shell);
        assert_eq!(shell.aliases["ll"], "ls -la");
        assert_eq!(shell.var("PROJ"), None);
        assert_eq!(shell.var("KEEP").as_deref(), Some("old"));
        assert!(!shell.vars.get_var("KEEP").unwrap().exported);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_last_kept_answer_wins() {
        let text = "allow /p/a\ndeny /p/b\ndeny /p/a\n";
        assert_eq!(trusted(text, Path::new("/p/a")), Some(false));
        assert_eq!(trusted(text, Path::new("/p/b")), Some(false));
        assert_eq!(trusted(text, Path::new("/p/c")), None);
    }
}
