//! `hzksh ai setup|status|remove`: registers `hzksh mcp`, under the name
//! `hzksh`, in the AI tools installed: by the tool's own command when it has
//! one, else in its config file. Every change is shown and confirmed first,
//! and a config file is copied to `<file>.hzksh.bak` before it is edited.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Map, Value, json};

use crate::ShellError;
use crate::i18n::tr;

const USAGE: &str = "usage: hzksh ai setup|status|remove [claude|codex|opencode|kiro|all] [--yes]";
/// The name the server is registered under.
const NAME: &str = "hzksh";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    Claude,
    Codex,
    Opencode,
    Kiro,
}

const TOOLS: [Tool; 4] = [Tool::Claude, Tool::Codex, Tool::Opencode, Tool::Kiro];

type Var<'a> = &'a dyn Fn(&str) -> Option<String>;

fn set(var: Var, name: &str) -> Option<PathBuf> {
    var(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The program `name` on PATH.
fn program(var: Var, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(&var("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| {
            file.metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Opencode => "opencode",
            Tool::Kiro => "kiro",
        }
    }

    /// The file that holds its MCP servers.
    fn file(self, var: Var) -> Option<PathBuf> {
        let home = set(var, "HOME");
        let under = |dir: &str| home.as_ref().map(|home| home.join(dir));
        Some(match self {
            Tool::Claude => set(var, "CLAUDE_CONFIG_DIR")
                .or(home.clone())?
                .join(".claude.json"),
            Tool::Codex => set(var, "CODEX_HOME")
                .or_else(|| under(".codex"))?
                .join("config.toml"),
            Tool::Opencode => {
                let dir = set(var, "XDG_CONFIG_HOME")
                    .or_else(|| under(".config"))?
                    .join("opencode");
                let json = dir.join("opencode.json");
                let commented = dir.join("opencode.jsonc");
                match !json.exists() && commented.exists() {
                    true => commented,
                    false => json,
                }
            }
            Tool::Kiro => under(".kiro")?.join("settings/mcp.json"),
        })
    }

    /// The program that edits the config itself, when there is one.
    fn cli(self, var: Var) -> Option<PathBuf> {
        match self {
            Tool::Claude => program(var, "claude"),
            Tool::Codex => program(var, "codex"),
            Tool::Opencode | Tool::Kiro => None,
        }
    }

    fn installed(self, var: Var) -> bool {
        let programs: &[&str] = match self {
            Tool::Claude => &["claude"],
            Tool::Codex => &["codex"],
            Tool::Opencode => &["opencode"],
            Tool::Kiro => &["kiro-cli", "kiro"],
        };
        let folder = match self {
            // Claude Code's file is its own to make.
            Tool::Claude => false,
            Tool::Kiro => set(var, "HOME").is_some_and(|home| home.join(".kiro").is_dir()),
            Tool::Codex | Tool::Opencode => self
                .file(var)
                .is_some_and(|file| file.parent().is_some_and(Path::is_dir)),
        };
        folder || programs.iter().any(|name| program(var, name).is_some())
    }
}

/// The program registered under [`NAME`] in the tool's config, if any.
fn registered(tool: Tool, var: Var) -> Option<String> {
    let text = std::fs::read_to_string(tool.file(var)?).ok()?;
    if tool == Tool::Codex {
        let table: toml::Table = text.parse().ok()?;
        let server = table.get("mcp_servers")?.get(NAME)?;
        return Some(
            server
                .get("command")
                .and_then(toml::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        );
    }
    let document: Value = serde_json::from_str(&text).ok()?;
    let server = match tool {
        Tool::Opencode => {
            let mcp = document.get("mcp")?;
            mcp.get("servers")
                .and_then(|servers| servers.get(NAME))
                .or_else(|| mcp.get(NAME))?
        }
        _ => document.get("mcpServers")?.get(NAME)?,
    };
    let command = match tool {
        Tool::Opencode => server.get("command").and_then(|parts| parts.get(0)),
        _ => server.get("command"),
    };
    Some(
        command
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
    )
}

enum Change {
    /// Runs of the tool's own command, in order; only the last must work.
    Run(PathBuf, Vec<Vec<String>>),
    /// The new text of the config file, and the entry it gains, if any.
    Edit {
        file: PathBuf,
        text: String,
        entry: Option<String>,
    },
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

/// How to add (`binary`) or remove (`None`) the server.
fn plan(tool: Tool, var: Var, binary: Option<&str>) -> Result<Change, String> {
    if let Some(cli) = tool.cli(var) {
        let scope: &[&str] = match tool {
            Tool::Claude => &["--scope", "user"],
            _ => &[],
        };
        let remove = [&args(&["mcp", "remove"])[..], &args(scope), &args(&[NAME])].concat();
        let mut runs = Vec::new();
        match binary {
            Some(binary) => {
                // `add` refuses a name that is taken.
                if registered(tool, var).is_some() {
                    runs.push(remove);
                }
                runs.push(
                    [
                        &args(&["mcp", "add"])[..],
                        &args(scope),
                        &args(&[NAME, "--", binary, "mcp"]),
                    ]
                    .concat(),
                );
            }
            None => runs.push(remove),
        }
        return Ok(Change::Run(cli, runs));
    }
    let file = tool
        .file(var)
        .ok_or_else(|| tr("HOME is not set").into_owned())?;
    // Claude Code rewrites its file all the time: only its command edits it.
    if tool == Tool::Claude {
        return Err(tr("claude: the program is not on PATH").into_owned());
    }
    let old = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("{}: {error}", file.display())),
    };
    let (text, entry) = match tool {
        Tool::Codex => edit_toml(&old, binary),
        _ => edit_json(tool, &old, binary),
    }
    .ok_or_else(|| {
        let entry = binary.map_or_else(String::new, |binary| entry(tool, binary));
        format!(
            "{}\n{entry}",
            tr(&format!(
                "{}: {} could not be edited without losing part of it; change it yourself",
                tool.name(),
                file.display()
            ))
        )
    })?;
    Ok(Change::Edit { file, text, entry })
}

/// What is added to the tool's config file, as text.
fn entry(tool: Tool, binary: &str) -> String {
    let command = toml::Value::from(binary);
    match tool {
        Tool::Codex => {
            format!("[mcp_servers.{NAME}]\ncommand = {command}\nargs = [\"mcp\"]")
        }
        Tool::Opencode => format!(
            "\"mcp\": {{ \"{NAME}\": {} }}",
            json!({"type": "local", "command": [binary, "mcp"], "enabled": true})
        ),
        _ => format!(
            "\"mcpServers\": {{ \"{NAME}\": {} }}",
            json!({"command": binary, "args": ["mcp"]})
        ),
    }
}

/// `old` with the server set or removed, every other line as it was.
/// `None` when that cannot be done.
fn edit_toml(old: &str, binary: Option<&str>) -> Option<(String, Option<String>)> {
    let mut expected: toml::Table = old.parse().ok()?;
    let ours = |line: &str| {
        let header: String = line
            .trim()
            .chars()
            .filter(|c| !matches!(c, ' ' | '"' | '\''))
            .collect();
        header
            .strip_prefix("[mcp_servers.hzksh")
            .is_some_and(|rest| rest.starts_with(']') || rest.starts_with('.'))
    };
    let mut kept = String::new();
    let mut skipping = false;
    for line in old.split_inclusive('\n') {
        if line.trim_start().starts_with('[') {
            skipping = ours(line);
        }
        if !skipping {
            kept.push_str(line);
        }
    }
    let added = binary.map(|binary| entry(Tool::Codex, binary));
    if let Some(added) = &added {
        while kept.ends_with("\n\n") {
            kept.pop();
        }
        if !kept.is_empty() {
            if !kept.ends_with('\n') {
                kept.push('\n');
            }
            kept.push('\n');
        }
        kept.push_str(added);
        kept.push('\n');
    }
    // Everything else must read as before.
    let others = |table: &mut toml::Table| {
        if let Some(servers) = table.get_mut("mcp_servers").and_then(|v| v.as_table_mut()) {
            servers.remove(NAME);
            if servers.is_empty() {
                table.remove("mcp_servers");
            }
        }
    };
    let mut new: toml::Table = kept.parse().ok()?;
    let present = new.get("mcp_servers").and_then(|s| s.get(NAME)).is_some();
    others(&mut expected);
    others(&mut new);
    (new == expected && present == binary.is_some()).then_some((kept, added))
}

/// The same for the JSON files. `None` for a file that is not plain JSON
/// (comments) or whose servers are not an object.
fn edit_json(tool: Tool, old: &str, binary: Option<&str>) -> Option<(String, Option<String>)> {
    let mut document: Value = match old.trim().is_empty() {
        true => json!({}),
        false => serde_json::from_str(old).ok()?,
    };
    let root = document.as_object_mut()?;
    let key = match tool {
        Tool::Opencode => "mcp",
        _ => "mcpServers",
    };
    if binary.is_some() && !root.contains_key(key) {
        root.insert(key.to_owned(), json!({}));
    }
    if let Some(mut servers) = root.get_mut(key) {
        // opencode 2 puts them under `mcp.servers`, without `enabled`.
        let nested = tool == Tool::Opencode && servers.get("servers").is_some();
        if nested {
            servers = servers.get_mut("servers")?;
        }
        let servers: &mut Map<String, Value> = servers.as_object_mut()?;
        match binary {
            Some(binary) => {
                let server = match tool {
                    Tool::Opencode if nested => {
                        json!({"type": "local", "command": [binary, "mcp"]})
                    }
                    Tool::Opencode => {
                        json!({"type": "local", "command": [binary, "mcp"], "enabled": true})
                    }
                    _ => json!({"command": binary, "args": ["mcp"]}),
                };
                servers.insert(NAME.to_owned(), server);
            }
            None => {
                servers.shift_remove(NAME);
            }
        }
    }
    let mut text = serde_json::to_string_pretty(&document).ok()?;
    text.push('\n');
    Some((text, binary.map(|binary| entry(tool, binary))))
}

fn backup(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".hzksh.bak");
    PathBuf::from(name)
}

fn describe(tool: Tool, change: &Change) -> String {
    match change {
        Change::Run(cli, runs) => runs
            .iter()
            .map(|run| {
                let line = std::iter::once(cli.display().to_string())
                    .chain(run.iter().map(|word| crate::builtins::quote(word)))
                    .collect::<Vec<_>>()
                    .join(" ");
                tr(&format!("{}: runs {line}", tool.name())).into_owned()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Change::Edit { file, entry, .. } => {
            let mut said = tr(&format!(
                "{}: changes {}, keeping a copy in {}",
                tool.name(),
                file.display(),
                backup(file).display()
            ))
            .into_owned();
            for line in entry.iter().flat_map(|entry| entry.lines()) {
                said.push_str("\n    ");
                said.push_str(line);
            }
            said
        }
    }
}

fn apply(change: &Change) -> Result<(), String> {
    match change {
        Change::Run(cli, runs) => {
            let mut failed = None;
            for run in runs {
                let status = Command::new(cli).args(run).status();
                failed = match status {
                    Ok(status) if status.success() => None,
                    Ok(status) => Some(format!("{}: {status}", cli.display())),
                    Err(error) => Some(format!("{}: {error}", cli.display())),
                };
            }
            failed.map_or(Ok(()), Err)
        }
        Change::Edit { file, text, .. } => {
            let say = |error: std::io::Error| format!("{}: {error}", file.display());
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(say)?;
            }
            match std::fs::read(file) {
                Ok(old) => {
                    let copy = backup(file);
                    // The copy holds what the file does: as private.
                    let mode = std::fs::metadata(file).map_err(say)?.permissions();
                    crate::fsx::write_atomic(&copy, &old).map_err(say)?;
                    std::fs::set_permissions(&copy, mode).map_err(say)?;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(say(error)),
            }
            crate::fsx::write_atomic(file, text.as_bytes()).map_err(say)
        }
    }
}

fn confirmed() -> Result<bool, ShellError> {
    if !std::io::stdin().is_terminal() {
        return Err(ShellError::new(
            "USAGE",
            "ai: not a terminal; pass --yes to apply",
        ));
    }
    print!("{}", tr("Apply? [y/N] "));
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    Ok(matches!(
        answer.trim().to_lowercase().as_str(),
        "y" | "yes" | "s" | "sim"
    ))
}

fn state(tool: Tool, var: Var, binary: &str) -> String {
    let name = tool.name();
    let text = match registered(tool, var) {
        Some(program) if program == binary => format!("{name}: hzksh is set up"),
        Some(program) => format!("{name}: hzksh is set up for another program ({program})"),
        None if tool.installed(var) => format!("{name}: hzksh is not set up"),
        None => format!("{name}: not installed"),
    };
    tr(&text).into_owned()
}

/// The line of `hzksh doctor`, when there is a tool to speak of.
pub(super) fn check(var: Var) -> Option<(bool, String)> {
    let names = |wanted: bool| {
        TOOLS
            .into_iter()
            .filter(|tool| tool.installed(var) && registered(*tool, var).is_some() == wanted)
            .map(Tool::name)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (with, without) = (names(true), names(false));
    match (with.is_empty(), without.is_empty()) {
        (true, true) => None,
        (_, false) => Some((false, format!("AI tools without hzksh mcp: {without}"))),
        (false, true) => Some((true, format!("hzksh mcp is set up in {with}"))),
    }
}

pub fn run(arguments: &[String]) -> Result<(), ShellError> {
    let usage = || ShellError::new("USAGE", USAGE);
    let yes = arguments.iter().any(|arg| arg == "--yes" || arg == "-y");
    let words: Vec<&str> = arguments
        .iter()
        .map(String::as_str)
        .filter(|arg| !matches!(*arg, "--yes" | "-y"))
        .collect();
    let (action, target) = match words.as_slice() {
        [action] => (*action, "all"),
        [action, target] => (*action, *target),
        _ => return Err(usage()),
    };
    let chosen: Vec<Tool> = match target {
        "all" => TOOLS.to_vec(),
        name => vec![
            TOOLS
                .into_iter()
                .find(|tool| tool.name() == name)
                .ok_or_else(usage)?,
        ],
    };
    let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let binary = crate::builtins::current_binary()
        .map_err(|error| ShellError::new("AI_SETUP", error.to_string()))?
        .display()
        .to_string();
    let add = match action {
        "status" => {
            for tool in chosen {
                println!("{}", state(tool, &var, &binary));
            }
            return Ok(());
        }
        "setup" => true,
        "remove" => false,
        _ => return Err(usage()),
    };
    let mut changes = Vec::new();
    let mut failed = false;
    for tool in chosen {
        // With `all`, only what is there; a tool named is set up anyway.
        let skip = match (add, registered(tool, &var)) {
            (true, Some(program)) => program == binary,
            (true, None) => target == "all" && !tool.installed(&var),
            (false, found) => found.is_none(),
        };
        if skip {
            println!("{}", state(tool, &var, &binary));
            continue;
        }
        match plan(tool, &var, add.then_some(binary.as_str())) {
            Ok(change) => changes.push((tool, change)),
            Err(why) => {
                eprintln!("{why}");
                failed = true;
            }
        }
    }
    // `[ai] mcp` follows: on with a setup, off when everything is removed.
    let config_file = crate::config::config_dir(&var).map(|dir| dir.join("config.toml"));
    let enabled = config_file
        .as_deref()
        .is_some_and(|file| crate::ai_sessions::mcp_enabled(&crate::config::Config::load(file).0));
    let switch = match add {
        true => !enabled && !failed,
        false => target == "all" && enabled,
    };
    if !changes.is_empty() || switch {
        for (tool, change) in &changes {
            println!("{}", describe(*tool, change));
        }
        if switch {
            println!(
                "{}",
                match add {
                    true => tr(
                        "config.toml: [ai] mcp = true (hzksh mcp answers; each shell leaves a small file for it)"
                    ),
                    false => tr("config.toml: [ai] mcp = false (hzksh mcp stops answering)"),
                }
            );
        }
        if !yes && !confirmed()? {
            return Err(ShellError::new("AI_SETUP", ""));
        }
        for (tool, change) in &changes {
            match apply(change) {
                Ok(()) => println!("{}", tr(&format!("{}: done", tool.name()))),
                Err(why) => {
                    eprintln!("{why}");
                    failed = true;
                }
            }
        }
        if let Some(file) = config_file
            .as_deref()
            .filter(|_| switch && !(add && failed))
        {
            let source = std::fs::read_to_string(file).unwrap_or_default();
            let (text, _) =
                crate::cli::config::set_in(&source, "ai", "mcp", &toml::Value::Boolean(add));
            crate::cli::config::save(file, &text)?;
        }
    } else if !failed {
        println!("{}", tr("nothing to change"));
    }
    match failed {
        true => Err(ShellError::new("AI_SETUP", "")),
        false => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_toml_keeps_every_other_line() {
        let old = "# mine\nmodel = \"x\"\n\n[mcp_servers.other]\ncommand = \"o\"\n";
        let (added, _) = edit_toml(old, Some("/b/hzksh")).unwrap();
        assert!(added.starts_with(old), "{added}");
        assert!(added.ends_with("[mcp_servers.hzksh]\ncommand = \"/b/hzksh\"\nargs = [\"mcp\"]\n"));
        let (removed, _) = edit_toml(&added, None).unwrap();
        assert_eq!(removed.trim_end(), old.trim_end());
        assert!(edit_toml("mcp_servers = { hzksh = { command = \"o\" } }\n", None).is_none());
        assert!(edit_toml("not toml [", Some("/b")).is_none());
    }

    #[test]
    fn json_keeps_the_order_and_refuses_comments() {
        let old = r#"{"z": 1, "a": {"b": 2}}"#;
        let (text, _) = edit_json(Tool::Kiro, old, Some("/b")).unwrap();
        assert!(text.find("\"z\"") < text.find("\"a\""), "{text}");
        assert!(text.contains("\"mcpServers\""), "{text}");
        let (text, _) = edit_json(Tool::Opencode, "", Some("/b")).unwrap();
        assert!(text.contains("\"enabled\": true"), "{text}");
        let (text, _) = edit_json(Tool::Opencode, r#"{"mcp":{"servers":{}}}"#, Some("/b")).unwrap();
        assert!(
            text.contains("\"servers\"") && !text.contains("enabled"),
            "{text}"
        );
        assert!(edit_json(Tool::Opencode, "// c\n{}", Some("/b")).is_none());
        assert!(edit_json(Tool::Kiro, r#"{"mcpServers": []}"#, Some("/b")).is_none());
    }
}
