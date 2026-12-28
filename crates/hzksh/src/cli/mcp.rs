//! `hzksh mcp`: a Model Context Protocol server over stdio (JSON-RPC 2.0,
//! one message a line), so AI tools can read and adjust the shell. Stdout
//! carries the protocol alone; what needs the shell's own commands runs
//! `hzksh` as a child with its output piped.

use std::io::{BufRead, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::ShellError;
use crate::ai_sessions;
use crate::config::{Config, DEFAULT_CONFIG, config_dir};
use crate::secrets::Secrets;

/// The protocol versions spoken, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];
const HISTORY_READ: i64 = 1000;
const HISTORY_SHOWN: usize = 20;
/// Most kept of each output of a command, in bytes.
const OUTPUT_CAP: usize = 30_000;
/// The sections `config_set` changes. The others can start programs or turn
/// protections off, so they stay with the person.
const SETTABLE: [&str; 11] = [
    "prompt", "colors", "icons", "ui", "editor", "cd", "terminal", "diff", "present", "git",
    "plugins",
];
const MASKED: &str = "[masked: looks like a secret]";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    if let Some(extra) = args.first() {
        return Err(ShellError::new(
            "USAGE",
            format!("hzksh mcp: unknown argument {extra}"),
        ));
    }
    if !ai_sessions::mcp_enabled(&config()) {
        return Err(ShellError::new(
            "MCP_OFF",
            crate::i18n::tr("hzksh mcp is off: `hzksh ai setup` turns it on, or [ai] mcp = true"),
        ));
    }
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else {
            break;
        };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let Some(answer) = handle(&line) else {
            continue;
        };
        // The client is gone: nothing left to serve.
        if writeln!(out, "{answer}")
            .and_then(|()| out.flush())
            .is_err()
        {
            break;
        }
    }
    Ok(())
}

fn failure(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The answer to one line; none for a notification.
fn handle(line: &[u8]) -> Option<Value> {
    let Ok(message) = serde_json::from_slice::<Value>(line) else {
        return Some(failure(&Value::Null, PARSE_ERROR, "not JSON"));
    };
    let id = message.get("id").cloned();
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        // A response to a request: this server sends none, so none is due.
        if message.get("result").is_some() || message.get("error").is_some() {
            return None;
        }
        let id = id.unwrap_or(Value::Null);
        return Some(failure(&id, INVALID_REQUEST, "not a JSON-RPC request"));
    };
    let id = id?;
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => call(&params),
        _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => failure(&id, code, &message),
    })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = VERSIONS
        .into_iter()
        .find(|known| Some(*known) == asked)
        .unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "hzksh", "version": env!("CARGO_PKG_VERSION")},
    })
}

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        },
    })
}

fn tools() -> Vec<Value> {
    let text = |description: &str| json!({"type": "string", "description": description});
    vec![
        tool(
            "shell_context",
            "What the user's hzksh shell is doing: the folder and recent command history of the \
             interactive session used last, the last command that failed, the hzksh version and \
             the prompt's design and color theme. Secrets are masked.",
            json!({}),
            &[],
        ),
        tool(
            "help",
            "The help of an hzksh builtin command; without a name, the list of builtins.",
            json!({"name": text("Builtin name, e.g. abbr")}),
            &[],
        ),
        tool(
            "explain",
            "What each part of a command line does, according to the programs installed. The \
             line is not run.",
            json!({"command": text("The command line to explain")}),
            &["command"],
        ),
        tool(
            "doctor",
            "Runs `hzksh doctor`: what makes the shell look or start wrong, and the fix of each.",
            json!({}),
            &[],
        ),
        tool(
            "config_get",
            "Reads hzksh's config.toml: one key (section.key, e.g. prompt.design) or, without \
             a key, the whole file.",
            json!({"key": text("section.key; omit for the whole file")}),
            &[],
        ),
        tool(
            "config_set",
            "Changes one key of hzksh's config.toml, keeping comments. The value is checked \
             first (an invalid one is not saved), the old file is kept as config.toml.bak and \
             the diff is returned. Only appearance and comfort sections: prompt, colors, icons, \
             ui, editor, cd, terminal, diff, present, git, and plugins.<name> = true/false.",
            json!({
                "key": text("section.key, e.g. prompt.lines"),
                "value": {"description": "New value: string, number, boolean or array"},
            }),
            &["key", "value"],
        ),
        tool(
            "propose_command",
            "Puts a one-line command at the next prompt of the user's interactive hzksh session, \
             for the user to review and run with Enter. Nothing is executed by this tool.",
            json!({"command": text("One line, without control characters")}),
            &["command"],
        ),
        tool(
            "run",
            "Runs a command line in hzksh, with the user's aliases and functions, and returns \
             its output and status. Off unless the user set [ai] mcp_run = true; otherwise use \
             propose_command.",
            json!({
                "command": text("The command line"),
                "cwd": text("Folder to run in; the current session's by default"),
                "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 600,
                    "description": "30 by default"},
            }),
            &["command"],
        ),
    ]
}

/// A tool's answer: text, or the reason it failed.
type Answer = Result<String, String>;

fn call(params: &Value) -> Result<Value, (i64, String)> {
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or((INVALID_PARAMS, "name is missing".to_owned()))?;
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    };
    let required = |key: &str| text(key).ok_or((INVALID_PARAMS, format!("{key} is missing")));
    let answer = match name {
        "shell_context" => shell_context(),
        "help" => help(text("name")),
        "explain" => explain(required("command")?),
        "doctor" => own(&["doctor"]),
        "config_get" => config_get(text("key")),
        "config_set" => {
            let value = arguments
                .get("value")
                .ok_or((INVALID_PARAMS, "value is missing".to_owned()))?;
            config_set(required("key")?, value)
        }
        "propose_command" => propose(required("command")?),
        "run" => run_command(
            required("command")?,
            text("cwd"),
            arguments.get("timeout_seconds").and_then(Value::as_u64),
        ),
        _ => return Err((INVALID_PARAMS, format!("unknown tool {name}"))),
    };
    let (text, failed) = match answer {
        Ok(text) => (text, false),
        Err(text) => (text, true),
    };
    Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
}

fn config_file() -> Result<PathBuf, String> {
    config_dir(&var)
        .map(|dir| dir.join("config.toml"))
        .ok_or_else(|| "HOME is not set".to_owned())
}

/// Read again at each call: the person changes it while the server runs.
fn config() -> Config {
    config_file()
        .map(|file| Config::load(&file).0)
        .unwrap_or_default()
}

/// `text` with every line that looks like a secret replaced.
fn masked(secrets: &Secrets, text: &str) -> String {
    text.lines()
        .map(|line| match secrets.found_in(line) {
            true => MASKED,
            false => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn shell_context() -> Answer {
    let config = config();
    let secrets = Secrets::from_config(&config).0;
    let history = ai_sessions::recent(HISTORY_READ);
    let open = ai_sessions::open_sessions(&var, &history);
    let session = match open.first() {
        Some(open) => Some(open.session),
        None => history
            .first()
            .and_then(|item| item.session_id.map(i64::from)),
    };
    let entry = |item: &reedline::HistoryItem| {
        json!({
            "command": masked(&secrets, &item.command_line),
            "cwd": item.cwd,
            "status": item.exit_status,
        })
    };
    let own: Vec<&reedline::HistoryItem> = history
        .iter()
        .filter(|item| item.session_id.map(i64::from) == session)
        .collect();
    let failed = own
        .iter()
        .find(|item| item.exit_status.is_some_and(|status| status != 0))
        .map(|item| entry(item));
    let recent: Vec<Value> = own
        .iter()
        .take(HISTORY_SHOWN)
        .rev()
        .map(|item| entry(item))
        .collect();
    let cwd = match open.first() {
        Some(open) => Some(open.cwd.display().to_string()),
        None => own.first().and_then(|item| item.cwd.clone()),
    };
    let chosen = |section: &str, key: &str, default: &str| {
        config
            .section(section)
            .and_then(|table| table.get(key))
            .and_then(toml::Value::as_str)
            .unwrap_or(default)
            .to_owned()
    };
    let context = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "session_open": !open.is_empty(),
        "cwd": cwd,
        "history": recent,
        "last_failed": failed,
        "design": chosen("prompt", "design", "lean"),
        "theme": chosen("colors", "theme", "dark"),
    });
    serde_json::to_string_pretty(&context).map_err(|error| error.to_string())
}

fn help(name: Option<&str>) -> Answer {
    let builtins = crate::builtins::info::HELP;
    let Some(name) = name else {
        return Ok(builtins
            .iter()
            .map(|(_, usage, _)| *usage)
            .collect::<Vec<_>>()
            .join("\n"));
    };
    builtins
        .iter()
        .find(|(own, _, _)| *own == name)
        .map(|(_, usage, description)| format!("{usage}\n    {}", crate::i18n::tr(description)))
        .ok_or_else(|| format!("{name} is not an hzksh builtin"))
}

/// What a child wrote and how it ended.
struct Ran {
    stdout: String,
    stderr: String,
    status: i32,
    timed_out: bool,
}

/// Reads `from` to its end in a thread, keeping the first [`OUTPUT_CAP`]
/// bytes.
fn drain(from: impl Read + Send + 'static, done: mpsc::Sender<()>) -> Arc<Mutex<Vec<u8>>> {
    let kept = Arc::new(Mutex::new(Vec::new()));
    let into = Arc::clone(&kept);
    std::thread::spawn(move || {
        let mut from = from;
        let mut buffer = [0; 4096];
        while let Ok(read @ 1..) = from.read(&mut buffer) {
            if let Ok(mut into) = into.lock() {
                let room = OUTPUT_CAP.saturating_sub(into.len());
                into.extend_from_slice(&buffer[..read.min(room)]);
            }
        }
        let _ = done.send(());
    });
    kept
}

/// Runs this binary with `args`, without input, and stops its process group
/// after `timeout`.
fn child(args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Result<Ran, String> {
    let binary = crate::builtins::current_binary().map_err(|error| error.to_string())?;
    let mut command = Command::new(binary);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let (done, ended) = mpsc::channel();
    let stdout = child.stdout.take().map(|out| drain(out, done.clone()));
    let stderr = child.stderr.take().map(|err| drain(err, done));
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            if let Ok(group) = i32::try_from(child.id()) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(group),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            break child.wait().map_err(|error| error.to_string())?;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    // A background job may keep a pipe open: what it wrote by now is all.
    for _ in 0..2 {
        if ended.recv_timeout(Duration::from_millis(500)).is_err() {
            break;
        }
    }
    let text = |kept: Option<Arc<Mutex<Vec<u8>>>>| {
        kept.and_then(|kept| {
            kept.lock()
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        })
        .unwrap_or_default()
    };
    Ok(Ran {
        stdout: text(stdout),
        stderr: text(stderr),
        status: status
            .code()
            .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)),
        timed_out,
    })
}

/// One of hzksh's own commands: its output, or its error.
fn own(args: &[&str]) -> Answer {
    let ran = child(args, None, Duration::from_secs(30))?;
    match ran.status {
        0 => Ok(ran.stdout),
        _ => Err(format!("{}{}", ran.stdout, ran.stderr)),
    }
}

fn explain(line: &str) -> Answer {
    let script = format!("explain {}", crate::builtins::quote(line));
    own(&["-c", &script])
}

fn config_get(key: Option<&str>) -> Answer {
    let secrets = Secrets::from_config(&config()).0;
    let text = match key {
        Some(key) => own(&["config", "get", key])?,
        None => {
            let file = config_file()?;
            match std::fs::read_to_string(&file) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Ok(format!(
                        "{} does not exist: every setting has its default",
                        file.display()
                    ));
                }
                Err(error) => return Err(error.to_string()),
            }
        }
    };
    // `prompt.x = "…"` and `x = "…"` both: the key is part of what gives a
    // secret away.
    match key {
        Some(key) if secrets.found_in(&format!("{key}={}", text.trim())) => Ok(MASKED.to_owned()),
        _ => Ok(masked(&secrets, &text)),
    }
}

/// Whether `config_set` may write `value` under `key`.
fn settable(key: &str, value: &Value) -> Result<(), String> {
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
    };
    let parts: Vec<&str> = key.split('.').collect();
    if !parts.iter().all(|part| plain(part)) {
        return Err(format!("{key} is not a key: use section.key"));
    }
    let allowed = match parts.as_slice() {
        ["icons"] => true,
        ["plugins", _] => value.is_boolean(),
        ["plugins", ..] | [_] => false,
        [section, ..] => SETTABLE.contains(section),
        [] => false,
    };
    match allowed {
        true => Ok(()),
        false => Err(format!(
            "{key} can start programs or turn a protection off: ask the user to change it \
             (hzksh config set {key} VALUE)"
        )),
    }
}

/// The lines that differ, from the first change to the last.
fn diff(old: &str, new: &str) -> String {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    if start + end == old.len() && old.len() == new.len() {
        return String::new();
    }
    let mut out = format!("@@ line {} @@\n", start + 1);
    for line in &old[start..old.len() - end] {
        out.push_str(&format!("-{line}\n"));
    }
    for line in &new[start..new.len() - end] {
        out.push_str(&format!("+{line}\n"));
    }
    out
}

fn config_set(key: &str, value: &Value) -> Answer {
    settable(key, value)?;
    let raw = match value {
        Value::String(text) => text.clone(),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) => value.to_string(),
        _ => return Err("value must be a string, number, boolean or array".to_owned()),
    };
    // A table would replace a whole section, past the check of its name.
    if matches!(super::config::parse_value(&raw), toml::Value::Table(_)) {
        return Err("value must not be a table".to_owned());
    }
    let file = config_file()?;
    let read = || std::fs::read_to_string(&file).unwrap_or_else(|_| DEFAULT_CONFIG.to_owned());
    let old = read();
    let said = own(&["config", "set", key, &raw])?;
    let secrets = Secrets::from_config(&config()).0;
    let changes = masked(&secrets, &diff(&old, &read()));
    Ok(format!(
        "{}{changes}\nsaved in {}; the old file is config.toml.bak",
        said,
        file.display()
    ))
}

fn propose(line: &str) -> Answer {
    ai_sessions::check(line)?;
    let history = ai_sessions::recent(HISTORY_READ);
    let open = ai_sessions::open_sessions(&var, &history);
    let session = open
        .first()
        .ok_or("no interactive hzksh session is open: show the command to the user instead")?;
    ai_sessions::propose(&var, session.session, line)?;
    Ok(format!(
        "proposed to the session in {}: it shows at its next prompt, and runs only if the user \
         presses Enter",
        session.cwd.display()
    ))
}

fn run_allowed(config: &Config) -> bool {
    config
        .section("ai")
        .and_then(|ai| ai.get("mcp_run"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(false)
}

fn run_command(line: &str, cwd: Option<&str>, timeout: Option<u64>) -> Answer {
    let config = config();
    if !run_allowed(&config) {
        return Err(
            "running commands is off. The user can turn it on with `hzksh config set \
             ai.mcp_run true`; until then use propose_command"
                .to_owned(),
        );
    }
    let cwd = match cwd {
        Some(cwd) => Some(PathBuf::from(cwd)),
        None => ai_sessions::open_sessions(&var, &ai_sessions::recent(HISTORY_READ))
            .into_iter()
            .next()
            .map(|open| open.cwd),
    };
    if let Some(cwd) = cwd.as_deref().filter(|cwd| !cwd.is_dir()) {
        return Err(format!("{}: not a folder", cwd.display()));
    }
    let timeout = Duration::from_secs(timeout.unwrap_or(30).clamp(1, 600));
    // `-i` reads ~/.hzkshrc: the user's aliases and functions.
    let ran = child(&["-i", "-c", line], cwd.as_deref(), timeout)?;
    let secrets = Secrets::from_config(&config).0;
    let mut text = format!("status: {}\n", ran.status);
    if ran.timed_out {
        text.push_str(&format!("stopped after {} s\n", timeout.as_secs()));
    }
    for (name, output) in [("stdout", &ran.stdout), ("stderr", &ran.stderr)] {
        if !output.is_empty() {
            text.push_str(&format!("{name}:\n{}\n", masked(&secrets, output)));
        }
    }
    match ran.status {
        0 => Ok(text),
        _ => Err(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_set_leaves_what_can_run_programs_to_the_person() {
        for key in [
            "prompt.lines",
            "colors.segments.node",
            "icons",
            "plugins.git",
        ] {
            assert!(settable(key, &json!(true)).is_ok(), "{key}");
        }
        for key in [
            "ai.mcp_run",
            "ai.command",
            "secrets.TOKEN",
            "build.source",
            "segments.custom.x.command",
            "safety.enabled",
            "plugins.magic-enter.git_command",
            "prompt",
            "prompt]\n[ai.mcp_run",
            "",
        ] {
            assert!(settable(key, &json!("x")).is_err(), "{key}");
        }
        assert!(settable("plugins.z", &json!("sh")).is_err());
    }

    #[test]
    fn the_diff_has_the_changed_lines_alone() {
        assert_eq!(diff("a\nb\nc\n", "a\nB\nc\n"), "@@ line 2 @@\n-b\n+B\n");
        assert_eq!(diff("a\nc\n", "a\nb\nc\n"), "@@ line 2 @@\n+b\n");
        assert_eq!(diff("a\n", "a\n"), "");
    }

    #[test]
    fn a_proposal_is_one_visible_line() {
        assert!(ai_sessions::check("git status && ls").is_ok());
        for line in ["", "a\nb", "a\rb", "a\x1b[2Jb", "a\tb", "rm \u{202e}x"] {
            assert!(ai_sessions::check(line).is_err(), "{line:?}");
        }
    }
}
