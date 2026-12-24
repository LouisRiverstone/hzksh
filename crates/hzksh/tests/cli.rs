//! The `hzksh` command line is part of what a release guarantees: the
//! snapshot in `fixtures/cli-help.txt` changes only on purpose. After a
//! deliberate change, `HZKSH_BLESS=1 cargo test --test cli` rewrites it.
#![allow(clippy::unwrap_used)]

const COMMANDS: [&str; 17] = [
    "bug-report",
    "config",
    "configure",
    "design",
    "doctor",
    "history",
    "icons",
    "keys",
    "plugin",
    "profile",
    "rebuild",
    "record",
    "set-default",
    "stats",
    "theme",
    "uninstall",
    "update",
];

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
    for command in COMMANDS {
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
fn version_is_one_line() {
    let version = help(&["--version"]);
    assert!(
        version.starts_with("hzksh ") && version.lines().count() == 1,
        "{version}"
    );
}
