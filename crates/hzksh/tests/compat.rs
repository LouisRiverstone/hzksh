//! Every script in `tests/compat/` runs under hzksh and under `/bin/sh`;
//! output (stdout and stderr) and exit status must be the same.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;

fn run(shell: &str, script: &Path) -> (String, i32) {
    let output = Command::new(shell)
        .arg(script)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", std::env::temp_dir())
        .env("TMPDIR", std::env::temp_dir())
        .output()
        .unwrap();
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (text, output.status.code().unwrap_or(-1))
}

#[test]
fn scripts_behave_like_bin_sh() {
    if !Path::new("/bin/sh").exists() {
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/compat");
    let mut scripts: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "sh"))
        .collect();
    scripts.sort();
    assert!(scripts.len() >= 10, "scripts in {}", dir.display());
    let failures: Vec<String> = scripts
        .iter()
        .filter_map(|script| {
            let expected = run("/bin/sh", script);
            let got = run(env!("CARGO_BIN_EXE_hzksh"), script);
            (expected != got).then(|| {
                format!(
                    "{}\n/bin/sh ({}):\n{}\nhzksh ({}):\n{}",
                    script.display(),
                    expected.1,
                    expected.0,
                    got.1,
                    got.0
                )
            })
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n---\n"));
}
