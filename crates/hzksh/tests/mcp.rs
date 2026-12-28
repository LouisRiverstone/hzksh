//! `hzksh mcp`: JSON-RPC on the binary's stdin and stdout, with a HOME of
//! its own.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use hzksh_testdir::TempDir;
use serde_json::{Value, json};

/// Sends `lines` to one server and returns its answers.
fn serve(home: &Path, lines: &[String]) -> Vec<Value> {
    if !home.join(".config/hzksh/config.toml").exists() {
        config(home, "");
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("mcp")
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn request(id: u32, method: &str, params: Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

/// The text of one tool call, and whether it failed.
fn call(home: &Path, name: &str, arguments: Value) -> (String, bool) {
    let params = json!({"name": name, "arguments": arguments});
    let answers = serve(home, &[request(1, "tools/call", params)]);
    let result = &answers[0]["result"];
    (
        result["content"][0]["text"].as_str().unwrap().to_owned(),
        result["isError"].as_bool().unwrap(),
    )
}

/// Writes `text` as the config, with the server turned on.
fn config(home: &Path, text: &str) {
    let text = match text.contains("[ai]\n") {
        true => text.replacen("[ai]\n", "[ai]\nmcp = true\n", 1),
        false => format!("{text}\n[ai]\nmcp = true\n"),
    };
    std::fs::create_dir_all(home.join(".config/hzksh")).unwrap();
    std::fs::write(home.join(".config/hzksh/config.toml"), text).unwrap();
}

/// Without `[ai] mcp = true` the server does not start.
#[test]
fn the_server_is_off_until_the_config_turns_it_on() {
    let home = TempDir::new("mcp-off");
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("mcp")
        .env_clear()
        .env("HOME", &*home)
        .env("PATH", "/usr/bin:/bin")
        .current_dir(&*home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("hzksh ai setup"), "{error}");
}

#[test]
fn the_handshake_lists_the_tools_and_errors_follow_json_rpc() {
    let home = TempDir::new("mcp-handshake");
    let answers = serve(
        &home,
        &[
            request(1, "initialize", json!({"protocolVersion": "2024-11-05"})),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}).to_string(),
            request(2, "initialize", json!({"protocolVersion": "1999-01-01"})),
            request(3, "ping", json!({})),
            request(4, "tools/list", json!({})),
            request(5, "nope", json!({})),
            request(6, "tools/call", json!({"name": "nope"})),
            "not json".to_owned(),
            "[]".to_owned(),
        ],
    );
    assert_eq!(answers.len(), 8, "{answers:?}");
    assert_eq!(answers[0]["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(answers[0]["result"]["serverInfo"]["name"], "hzksh");
    assert_eq!(answers[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(answers[2]["result"], json!({}));
    let names: Vec<&str> = answers[3]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "shell_context",
            "help",
            "explain",
            "doctor",
            "config_get",
            "config_set",
            "propose_command",
            "run"
        ]
    );
    assert_eq!(answers[4]["error"]["code"], -32601);
    assert_eq!(answers[5]["error"]["code"], -32602);
    assert_eq!(answers[6]["error"]["code"], -32700);
    assert_eq!(answers[6]["id"], Value::Null);
    assert_eq!(answers[7]["error"]["code"], -32600);
}

#[test]
fn help_explain_doctor_and_context_answer() {
    let home = TempDir::new("mcp-reading");
    let (text, failed) = call(&home, "help", json!({"name": "cd"}));
    assert!(!failed && text.starts_with("cd "), "{text}");
    let (text, failed) = call(&home, "explain", json!({"command": "cd /tmp && pwd"}));
    assert!(
        !failed && text.contains("only if this one worked"),
        "{text}"
    );
    let (text, failed) = call(&home, "doctor", json!({}));
    assert!(!failed && !text.contains('\x1b'), "{text}");
    let (text, failed) = call(&home, "shell_context", json!({}));
    let context: Value = serde_json::from_str(&text).unwrap();
    assert!(!failed);
    assert_eq!(context["session_open"], false);
    assert_eq!(context["theme"], "dark");
}

#[test]
fn config_set_checks_keeps_comments_and_shows_the_diff() {
    let home = TempDir::new("mcp-config");
    config(&home, "# mine\n[prompt]\nlines = 2 # two\n");
    let file = home.join(".config/hzksh/config.toml");
    let (text, failed) = call(
        &home,
        "config_set",
        json!({"key": "prompt.lines", "value": 1}),
    );
    assert!(!failed, "{text}");
    assert!(text.contains("-lines = 2 # two\n+lines = 1"), "{text}");
    let now = std::fs::read_to_string(&file).unwrap();
    assert!(now.starts_with("# mine\n"), "{now}");
    assert!(file.with_extension("toml.bak").exists());
    for (key, value) in [
        ("prompt.lines", json!("many")),
        ("ai.mcp_run", json!(true)),
        ("prompt.lines", json!({"a": 1})),
    ] {
        let (text, failed) = call(&home, "config_set", json!({"key": key, "value": value}));
        assert!(failed, "{key}: {text}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), now);
    let (text, _) = call(&home, "config_get", json!({"key": "prompt.lines"}));
    assert_eq!(text.trim(), "1");
}

#[test]
fn run_is_off_until_the_config_allows_it() {
    let home = TempDir::new("mcp-run");
    let (text, failed) = call(&home, "run", json!({"command": "echo no"}));
    assert!(failed && text.contains("ai.mcp_run true"), "{text}");
    config(&home, "[ai]\nmcp_run = true\n");
    std::fs::write(home.join(".hzkshrc"), "alias greet='echo hello'\n").unwrap();
    let (text, failed) = call(&home, "run", json!({"command": "greet; exit 3"}));
    assert!(failed, "{text}");
    assert!(
        text.starts_with("status: 3\n") && text.contains("hello"),
        "{text}"
    );
    let started = Instant::now();
    let (text, failed) = call(
        &home,
        "run",
        json!({"command": "echo before; sleep 30", "timeout_seconds": 1}),
    );
    assert!(failed && text.contains("stopped after 1 s"), "{text}");
    assert!(text.contains("before"), "{text}");
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn propose_command_needs_an_open_shell_and_one_line() {
    let home = TempDir::new("mcp-propose");
    let (text, failed) = call(&home, "propose_command", json!({"command": "ls"}));
    assert!(failed && text.contains("no interactive"), "{text}");
    let (text, failed) = call(&home, "propose_command", json!({"command": "ls\nrm x"}));
    assert!(failed && text.contains("line break"), "{text}");
}
