//! With fake tools on PATH: scripts that print what they were given.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hzksh_api::testing::FakeShell;
use hzksh_api::{HistoryEntry, PluginError, Shell};
use hzksh_testdir::TempDir;

use crate::run::{Tool, split};
use crate::{prompt, reply};

struct Session {
    shell: FakeShell,
    history: Vec<HistoryEntry>,
    output: Option<String>,
}

impl Shell for Session {
    fn cwd(&self) -> &Path {
        self.shell.cwd()
    }
    fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
        self.shell.chdir(path)
    }
    fn var(&self, name: &str) -> Option<String> {
        self.shell.var(name)
    }
    fn set_var(&mut self, name: &str, value: &str, export: bool) {
        self.shell.set_var(name, value, export);
    }
    fn unset_var(&mut self, name: &str) {
        self.shell.unset_var(name);
    }
    fn last_status(&self) -> i32 {
        0
    }
    fn history(&self, _: usize) -> Vec<String> {
        Vec::new()
    }
    fn env(&self) -> Vec<(String, String)> {
        self.shell.env()
    }
    fn history_entries(&self, _: usize) -> Vec<HistoryEntry> {
        self.history.clone()
    }
    fn last_output(&self) -> Option<String> {
        self.output.clone()
    }
    fn looks_secret(&self, text: &str) -> bool {
        text.contains("sk-")
    }
}

fn entry(command: &str, status: i64) -> HistoryEntry {
    HistoryEntry {
        command: command.to_owned(),
        status: Some(status),
        ..HistoryEntry::default()
    }
}

fn session(dir: &Path) -> Session {
    let path = dir.display().to_string();
    let vars = [("PATH", path.as_str()), ("API_TOKEN", "hunter2")];
    Session {
        shell: FakeShell::new(dir, &vars),
        history: Vec::new(),
        output: None,
    }
}

fn fake(dir: &Path, name: &str, script: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

const LIMIT: Duration = Duration::from_secs(10);

#[test]
fn auto_takes_the_first_installed_and_a_command_wins() {
    let dir = TempDir::new("ai-find");
    let mut shell = session(&dir);
    assert_eq!(Tool::find("auto", "", &shell).unwrap_err().status, 127);
    fake(&dir, "kiro-cli", "true");
    assert_eq!(Tool::find("auto", "", &shell).unwrap().program, "kiro-cli");
    fake(&dir, "codex", "true");
    assert_eq!(Tool::find("auto", "", &shell).unwrap().program, "codex");
    assert_eq!(Tool::find("kiro", "", &shell).unwrap().program, "kiro-cli");
    assert_eq!(Tool::find("gpt", "", &shell).unwrap_err().status, 127);
    let own = Tool::find("codex", "llm -s 'be brief' {prompt}", &shell).unwrap();
    assert_eq!(own.args, ["-s", "be brief", "{prompt}"]);
    let missing = Tool::find("claude", "", &shell).unwrap();
    let failure = missing.ask("x", LIMIT, &mut shell).unwrap_err();
    assert_eq!(failure.status, 127);
    assert_eq!(split("a \"\" b"), ["a", "", "b"]);
}

#[test]
fn each_tool_gets_its_read_only_arguments_and_the_prompt() {
    let dir = TempDir::new("ai-args");
    let mut shell = session(&dir);
    let script = "printf '[%s]' \"$@\"; printf ' in='; /bin/cat";
    for name in ["claude", "codex", "opencode", "kiro-cli"] {
        fake(&dir, name, script);
    }
    let mut ask = |harness: &str| {
        let tool = Tool::find(harness, "", &shell).unwrap();
        tool.ask("hello", LIMIT, &mut shell).unwrap()
    };
    assert_eq!(
        ask("claude"),
        "[-p][--safe-mode][--no-session-persistence][--tools][] in=hello"
    );
    assert_eq!(
        ask("codex"),
        "[exec][--sandbox][read-only][--skip-git-repo-check][--ephemeral][--color][never][-] in=hello"
    );
    assert_eq!(ask("opencode"), "[run][--agent][plan][hello] in=");
    assert_eq!(ask("kiro"), "[chat][--no-interactive][hello] in=");
}

#[test]
fn a_slow_or_failing_tool_ends_with_its_status() {
    let dir = TempDir::new("ai-slow");
    let mut shell = session(&dir);
    let slow = fake(&dir, "slow", "/bin/sleep 30");
    let tool = Tool::find("auto", &slow.display().to_string(), &shell).unwrap();
    let failure = tool
        .ask("x", Duration::from_millis(200), &mut shell)
        .unwrap_err();
    assert_eq!(failure.status, 124);
    let broken = fake(&dir, "broken", "echo 'not logged in' >&2; exit 3");
    let tool = Tool::find("auto", &broken.display().to_string(), &shell).unwrap();
    let failure = tool.ask("x", LIMIT, &mut shell).unwrap_err();
    assert_eq!(failure.status, 1);
    assert!(
        failure.message.ends_with("not logged in"),
        "{}",
        failure.message
    );
}

#[test]
fn the_prompt_has_the_context_without_variables_or_secrets() {
    let dir = TempDir::new("ai-prompt");
    let mut shell = session(&dir);
    shell.history = vec![
        entry("ai what now", 0),
        entry("make deploy", 2),
        entry("ls", 0),
    ];
    shell.output = Some("boom\nkey sk-123\n".to_owned());
    let text = prompt::fix(&shell).unwrap();
    assert!(
        text.contains("Last command: make deploy\nIts exit status: 2\n"),
        "{text}"
    );
    assert!(text.contains("What it wrote:\nboom\n[masked]\n"), "{text}");
    assert!(text.contains("hzksh"), "{text}");
    assert!(
        !text.contains("hunter2") && !text.contains("sk-123"),
        "{text}"
    );
    // An older failure goes without the newer command's output.
    shell.history = vec![entry("ls", 0), entry("make deploy", 2)];
    assert!(!prompt::fix(&shell).unwrap().contains("What it wrote"));
    shell.history = vec![entry("ls", 0)];
    assert_eq!(prompt::fix(&shell), None);
    let asked = prompt::question("is sk-123 a key?", &shell);
    assert!(asked.ends_with("Question: [masked]"), "{asked}");
}

#[test]
fn the_command_loses_fences_and_escapes() {
    assert_eq!(
        reply::command("```sh\nls -la\n```").as_deref(),
        Some("ls -la")
    );
    assert_eq!(
        reply::command("$ du -sh .\nmore").as_deref(),
        Some("du -sh .")
    );
    assert_eq!(reply::command("`pwd`").as_deref(), Some("pwd"));
    assert_eq!(reply::command("```\n```"), None);
    assert_eq!(reply::clean("\u{1b}[31ma\u{1b}]0;t\u{7}b\r\u{1b}[0m"), "ab");
    let (why, line) = reply::fix("No such target.\n\n```bash\nmake build\n```\n");
    assert_eq!(
        (why.as_str(), line.as_deref()),
        ("No such target.", Some("make build"))
    );
    let (why, line) = reply::fix("Typo.\ngit status");
    assert_eq!(
        (why.as_str(), line.as_deref()),
        ("Typo.", Some("git status"))
    );
}
