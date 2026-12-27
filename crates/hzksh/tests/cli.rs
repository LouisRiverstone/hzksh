//! The `hzksh` command line is part of what a release guarantees: the
//! snapshot in `fixtures/cli-help.txt` changes only on purpose. After a
//! deliberate change, `HZKSH_BLESS=1 cargo test --test cli` rewrites it.
#![allow(clippy::unwrap_used)]

/// Every subcommand, from the binary's own list, so a new one cannot be
/// left out of the snapshot.
fn commands() -> Vec<&'static str> {
    hzksh::SUBCOMMANDS.iter().map(|(name, _)| *name).collect()
}

fn help(args: &[&str]) -> String {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(args)
        .env("HOME", std::env::temp_dir())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "hzksh {args:?}");
    assert!(output.stderr.is_empty(), "hzksh {args:?}: stderr");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn every_command_answers_help_and_matches_the_snapshot() {
    let mut shown = format!("$ hzksh --help\n{}", help(&["--help"]));
    for command in commands() {
        let long = help(&[command, "--help"]);
        assert_eq!(
            long,
            help(&[command, "-h"]),
            "{command}: -h and --help differ"
        );
        shown.push_str(&format!("\n$ hzksh {command} --help\n{long}"));
    }
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/cli-help.txt");
    if std::env::var_os("HZKSH_BLESS").is_some() {
        std::fs::write(file, &shown).unwrap();
        return;
    }
    let saved = std::fs::read_to_string(file).unwrap_or_default();
    assert!(
        saved == shown,
        "the command line changed; if on purpose, run HZKSH_BLESS=1 cargo test --test cli\n{shown}"
    );
}

#[test]
fn the_general_help_names_every_command() {
    let general = help(&["--help"]);
    for command in commands() {
        assert!(
            general.contains(&format!("\n  {command} ")),
            "hzksh --help does not name {command}"
        );
    }
}

#[test]
fn version_is_one_line() {
    let version = help(&["--version"]);
    assert!(
        version.starts_with("hzksh ") && version.lines().count() == 1,
        "{version}"
    );
}

/// The commands speak the shell's language, not only the shell itself.
#[test]
fn commands_follow_the_locale() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["tour", "--step", "1"])
        .env("HOME", std::env::temp_dir())
        .env("NO_COLOR", "1")
        .env("LANG", "pt_BR.UTF-8")
        .env_remove("LC_ALL")
        .env_remove("LC_MESSAGES")
        .output()
        .unwrap();
    let shown = String::from_utf8(output.stdout).unwrap();
    assert!(shown.contains("1/7  Sugestões"), "{shown}");
}

/// A fake `ssh` that runs the command it is given here, with the "host"
/// HOME in `FAKE_REMOTE`, and logs each call.
fn fake_ssh(root: &std::path::Path) -> std::path::PathBuf {
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let script = "#!/bin/sh\necho \"ssh $*\" >> \"$FAKE_LOG\"\n\
        while [ $# -gt 0 ]; do case \"$1\" in -o|-p|-i) shift 2;; -*) shift;; *) break;; esac; done\n\
        shift\ncd \"$FAKE_REMOTE\" && HOME=\"$FAKE_REMOTE\" exec sh -c \"$*\"\n";
    let ssh = bin.join("ssh");
    std::fs::write(&ssh, script).unwrap();
    std::fs::set_permissions(&ssh, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    bin
}

fn ssh_session(root: &std::path::Path, args: &[&str], input: &str) -> (String, String) {
    use std::io::Write;
    let bin = root.join("bin");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("ssh")
        .args(args)
        .env_clear()
        .env("HOME", root.join("local"))
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("FAKE_LOG", root.join("log"))
        .env("FAKE_REMOTE", root.join("remote"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (text(&output.stdout), text(&output.stderr))
}

#[test]
fn ssh_takes_the_shell_and_config_to_the_host_cache() {
    let root = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-ssh-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("local/.config/hzksh")).unwrap();
    std::fs::create_dir_all(root.join("remote")).unwrap();
    std::fs::write(
        root.join("local/.config/hzksh/config.toml"),
        "[prompt]\nlines = 1\n",
    )
    .unwrap();
    fake_ssh(&root);
    let cache = root.join("remote/.cache/hzksh-remote");
    let (out, err) = ssh_session(
        &root,
        &["myhost"],
        "echo \"at $HZKSH_CONFIG_HOME ${XDG_CONFIG_HOME:-unset}\"\nexit\n",
    );
    assert!(
        out.contains(&format!("at {}/config unset", cache.display())),
        "{out}{err}"
    );
    assert!(
        cache
            .join(format!("bin/{}/hzksh", env!("CARGO_PKG_VERSION")))
            .is_file()
    );
    assert!(cache.join("config/hzksh/config.toml").is_file());
    // Only the cache folder on the host.
    let entries: Vec<_> = std::fs::read_dir(root.join("remote"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries, [".cache"]);
    // The second time the binary is already there.
    std::fs::write(root.join("log"), "").unwrap();
    ssh_session(&root, &["myhost"], "exit\n");
    let log = std::fs::read_to_string(root.join("log")).unwrap();
    assert!(!log.contains("cat >"), "{log}");
    let (out, _) = ssh_session(&root, &["--clean", "myhost"], "");
    assert!(out.contains("removed ~/.cache/hzksh-remote on myhost"));
    assert!(!cache.exists());
    // A host that is not Linux gets its own shell.
    std::fs::write(root.join("bin/uname"), "#!/bin/sh\necho Darwin arm64\n").unwrap();
    std::fs::set_permissions(
        root.join("bin/uname"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    std::fs::write(root.join("log"), "").unwrap();
    let (_, err) = ssh_session(&root, &["myhost"], "");
    assert!(
        err.contains(
            "myhost runs Darwin; hzksh ssh takes Linux hosts; opening the host's own shell"
        ),
        "{err}"
    );
    let log = std::fs::read_to_string(root.join("log")).unwrap();
    assert_eq!(log.lines().last(), Some("ssh myhost"));
    let _ = std::fs::remove_dir_all(&root);
}

/// `--windows-console` turns a console code page into UTF-8, drops the
/// `\r` of `\r\n` in a pipe, and ends with the program's status.
#[test]
fn windows_console_output_comes_back_as_utf8() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args([
            "--windows-console",
            "850",
            "/bin/sh",
            "-c",
            r"printf 'conex\306o\r\n'; exit 4",
        ])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "conexão\n");
    assert_eq!(output.status.code(), Some(4));
}

/// Two computers share their config through one bare repository; a file
/// with a secret never reaches it.
#[test]
fn sync_carries_the_config_between_two_homes() {
    let root = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-sync-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root);
    let remote = root.join("remote.git");
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .unwrap()
    };
    git(&["init", "-q", "--bare", remote.to_str().unwrap()]);
    let (a, b) = (root.join("a"), root.join("b"));
    std::fs::create_dir_all(a.join(".config/hzksh")).unwrap();
    std::fs::write(a.join(".hzkshrc"), "alias gg='git status'\n").unwrap();
    std::fs::write(
        a.join(".config/hzksh/snippets.toml"),
        "api_key = \"sk-abc123\"\n",
    )
    .unwrap();
    let sync = |home: &std::path::Path, args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .arg("sync")
            .args(args)
            .env_clear()
            .env("HOME", home)
            .env("PATH", std::env::var("PATH").unwrap())
            .output()
            .unwrap()
    };
    let first = sync(&a, &["init", remote.to_str().unwrap()]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(String::from_utf8_lossy(&first.stdout).contains("looks like a secret"));
    assert!(
        sync(&b, &["clone", remote.to_str().unwrap()])
            .status
            .success()
    );
    assert_eq!(
        std::fs::read_to_string(b.join(".hzkshrc")).unwrap(),
        "alias gg='git status'\n"
    );
    assert!(!b.join(".config/hzksh/snippets.toml").exists());
    std::fs::write(b.join(".hzkshrc"), "alias ll='ls -l'\n").unwrap();
    assert!(sync(&b, &[]).status.success());
    assert!(sync(&a, &[]).status.success());
    assert_eq!(
        std::fs::read_to_string(a.join(".hzkshrc")).unwrap(),
        "alias ll='ls -l'\n"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

/// A file left out of the sync for holding a secret is not overwritten by
/// the repository's older copy of it.
#[test]
fn sync_leaves_a_file_with_a_secret_alone() {
    let root = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-sync-secret-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root);
    let remote = root.join("remote.git");
    std::process::Command::new("git")
        .args(["init", "-q", "--bare", remote.to_str().unwrap()])
        .output()
        .unwrap();
    let home = root.join("a");
    let rc = home.join(".hzkshrc");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(&rc, "alias gg='git status'\n").unwrap();
    let sync = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .arg("sync")
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", std::env::var("PATH").unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    sync(&["init", remote.to_str().unwrap()]);
    let edited = "alias gg='git status'\nexport API_KEY=sk-abc123456789012345678901234\n";
    std::fs::write(&rc, edited).unwrap();
    assert!(sync(&[]).contains("looks like a secret"));
    assert_eq!(std::fs::read_to_string(&rc).unwrap(), edited);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn history_prune_counts_then_removes() {
    let home = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-cli-prune-{}", std::process::id())),
    );
    let config = home.join(".config/hzksh");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[history]\nmax_entries = 1\n").unwrap();
    std::fs::write(home.join("old"), "one\ntwo\nthree\n").unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .args(args)
            .env_clear()
            .env("HOME", &home)
            .output()
            .unwrap();
        assert!(output.status.success(), "hzksh {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let old = home.join("old");
    run(&["history", "import", old.to_str().unwrap()]);
    let dry = run(&["history", "prune", "--dry-run"]);
    assert_eq!(dry, "history entries that would be removed: 2\n");
    let gone = run(&["history", "prune"]);
    assert_eq!(gone, "history entries removed: 2\n");
    assert_eq!(run(&["history", "export"]), "three\n");
    std::fs::remove_dir_all(home).unwrap();
}
