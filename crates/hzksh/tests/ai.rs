//! `hzksh ai setup|status|remove` with a HOME of its own and fake `claude`
//! and `codex` programs that note what they were asked.
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use hzksh_testdir::TempDir;

fn ai(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("ai")
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", home.join("bin"))
        .current_dir(home)
        .output()
        .unwrap()
}

fn said(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn fake(home: &Path, name: &str) {
    let file = home.join("bin").join(name);
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(
        &file,
        "#!/bin/sh\necho \"${0##*/} $*\" >> \"$HOME/asked\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_tools_own_commands_register_the_server() {
    let home = TempDir::new("ai-cli");
    fake(&home, "claude");
    fake(&home, "codex");
    let output = ai(&home, &["setup", "--yes"]);
    assert!(output.status.success(), "{}", said(&output));
    let asked = std::fs::read_to_string(home.join("asked")).unwrap();
    let binary = std::fs::canonicalize(env!("CARGO_BIN_EXE_hzksh")).unwrap();
    let binary = binary.display();
    assert!(
        asked.contains(&format!(
            "claude mcp add --scope user hzksh -- {binary} mcp\n"
        )),
        "{asked}"
    );
    assert!(
        asked.contains(&format!("codex mcp add hzksh -- {binary} mcp\n")),
        "{asked}"
    );
}

#[test]
fn config_files_are_shown_backed_up_edited_and_restored() {
    let home = TempDir::new("ai-files");
    let kiro = home.join(".kiro/settings/mcp.json");
    let opencode = home.join(".config/opencode/opencode.json");
    let codex = home.join(".codex/config.toml");
    for (file, text) in [
        (&kiro, r#"{"mcpServers": {"other": {"command": "o"}}}"#),
        (&opencode, r#"{"theme": "x"}"#),
        (&codex, "# mine\nmodel = \"x\"\n"),
    ] {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    // Without a terminal or --yes, nothing changes.
    let output = ai(&home, &["setup"]);
    assert!(!output.status.success());
    assert!(said(&output).contains("--yes"), "{}", said(&output));
    assert!(said(&output).contains("opencode.json"), "{}", said(&output));
    assert_eq!(
        std::fs::read_to_string(&opencode).unwrap(),
        r#"{"theme": "x"}"#
    );
    let shell_config = home.join(".config/hzksh/config.toml");
    assert!(
        said(&output).contains("[ai] mcp = true"),
        "{}",
        said(&output)
    );
    assert!(!shell_config.exists());

    let output = ai(&home, &["setup", "--yes"]);
    assert!(output.status.success(), "{}", said(&output));
    let read = |file: &Path| std::fs::read_to_string(file).unwrap();
    // The server is turned on with the setup.
    assert!(
        read(&shell_config).contains("[ai]\nmcp = true"),
        "{}",
        read(&shell_config)
    );
    assert!(read(&kiro).contains("\"other\"") && read(&kiro).contains("\"hzksh\""));
    assert!(read(&opencode).contains("\"theme\": \"x\"") && read(&opencode).contains("\"local\""));
    assert!(read(&codex).starts_with("# mine\nmodel = \"x\"\n\n[mcp_servers.hzksh]\n"));
    assert_eq!(
        read(&home.join(".codex/config.toml.hzksh.bak")),
        "# mine\nmodel = \"x\"\n"
    );
    let status = said(&ai(&home, &["status"]));
    for line in [
        "claude: not installed",
        "codex: hzksh is set up",
        "opencode: hzksh is set up",
        "kiro: hzksh is set up",
    ] {
        assert!(status.contains(line), "{status}");
    }

    let output = ai(&home, &["remove", "--yes"]);
    assert!(output.status.success(), "{}", said(&output));
    assert!(!read(&kiro).contains("hzksh") && read(&kiro).contains("\"other\""));
    assert!(!read(&opencode).contains("hzksh"));
    assert_eq!(read(&codex).trim_end(), "# mine\nmodel = \"x\"");
    // And off when everything is removed.
    assert!(
        read(&shell_config).contains("mcp = false"),
        "{}",
        read(&shell_config)
    );
}

#[test]
fn a_file_with_comments_is_left_alone() {
    let home = TempDir::new("ai-comments");
    let file = home.join(".config/opencode/opencode.jsonc");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "// mine\n{}\n").unwrap();
    let output = ai(&home, &["setup", "opencode", "--yes"]);
    assert!(!output.status.success());
    assert!(
        said(&output).contains("\"type\":\"local\""),
        "{}",
        said(&output)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "// mine\n{}\n");
}

#[test]
fn a_wrong_target_prints_the_usage() {
    let home = TempDir::new("ai-usage");
    let output = ai(&home, &["setup", "other"]);
    assert!(!output.status.success() && said(&output).contains("usage: hzksh ai"));
}
