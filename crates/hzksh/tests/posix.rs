//! Posix mode against bash: the same script gives the same output and
//! status in both. Skipped where bash is not installed.
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::Command;

fn has_bash() -> bool {
    Command::new("bash")
        .arg("-c")
        .arg("true")
        .status()
        .is_ok_and(|s| s.success())
}

/// A scratch directory with a few files, for the globs.
fn workdir(name: &str) -> hzksh_testdir::TempDir {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-posix-{name}-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for file in ["a1.txt", "a2.txt", "b.log"] {
        std::fs::write(dir.join(file), "x\n").unwrap();
    }
    dir
}

fn run(program: &str, args: &[&str], dir: &Path) -> (String, String, i32) {
    let output = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (
        text(&output.stdout),
        text(&output.stderr),
        output.status.code().unwrap_or(-1),
    )
}

const CASES: &[&str] = &[
    r#"x="a  b"; printf '[%s]' $x; echo"#,
    r#"p='a*.txt'; echo $p"#,
    r#"echo 'a\tb' "c\nd""#,
    r#"echo -e 'a\tb'"#,
    r#"y=0; echo 1 | read y; echo "y=$y""#,
    r#"printf '1\n2\n' | while read l; do echo "L$l"; done"#,
    r#"IFS=:; v='a:b::c'; for i in $v; do echo "[$i]"; done"#,
    r#"IFS=; v='a b'; printf '[%s]' $v; echo"#,
    r#"printf '[%s]' $(echo 'q  r'); echo"#,
    r#"set -- 'a b' c; for i in $@; do echo "[$i]"; done; for i in "$@"; do echo "<$i>"; done"#,
    r#"set -- a b; IFS=-; echo "$*" $*"#,
    r#"set --; for a in "$@"; do echo no; done; echo none"#,
    r#"e=; printf '[%s]' $e "$e"; echo"#,
    r#"echo "${U:-"N/A"}" "${U:-x"y"z}""#,
    r#"[ -d "" ] || echo empty-is-no-dir"#,
    r#"f() { local IFS=,; set -- $1; echo $#; }; f a,b,c"#,
    r#"x='*'; case a in $x) echo star;; esac"#,
    r#"x='b*'; [ -n "$(echo $x)" ] && echo $x"#,
    r#"echo a \
b"#,
    r#"set -e; [ -o errexit ] && echo on; set -o pipefail; test -o pipefail && echo pf"#,
    r#"[ ! -o noglob ] && echo off; [ -o nosuchopt ]; echo $?; [ ! -o nosuchopt ]; echo $?"#,
    r#"set -e; [ -o errexit -a -n x ] && echo a; [ x -a -o errexit ] && echo b; [ -n "" -o -n x ] && echo c"#,
    r#"for w in -o "-o -o" "-o -o -o" "a -o b" "-o = -o" "x -o -o" "! -o" "-o errexit -a x" "-o errexit = x" "-o x -o" "-o a b"; do [ $w ]; echo $?; done"#,
    r#"[ \( -o errexit \) ]; echo $?; [ \( -o \) -a x ]; echo $?; [ ! -o errexit -a x ]; echo $?"#,
    r#"[ x -a \( -o \) ]; echo $?; [ \( -n \) -a x ]; echo $?; [ \( x -o -o \) -a y ]; echo $?; [ x -a -o \) ]; echo $?"#,
];

#[test]
fn posix_mode_matches_bash() {
    if !has_bash() {
        return;
    }
    let dir = workdir("cases");
    let hzksh = env!("CARGO_BIN_EXE_hzksh");
    for case in CASES {
        let ours = run(hzksh, &["--norc", "--posix", "-c", case], &dir);
        let theirs = run("bash", &["-c", case], &dir);
        assert_eq!((ours.0, ours.2), (theirs.0, theirs.2), "{case}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_bash_shebang_picks_posix_mode_and_source_gives_it_back() {
    let dir = workdir("shebang");
    std::fs::write(
        dir.join("b.sh"),
        "#!/usr/bin/env bash\nx='a  b'; printf '[%s]' $x; echo\n",
    )
    .unwrap();
    std::fs::write(dir.join("own.sh"), "x='a  b'; printf '[%s]' $x; echo\n").unwrap();
    let hzksh = env!("CARGO_BIN_EXE_hzksh");
    assert_eq!(run(hzksh, &["--norc", "b.sh"], &dir).0, "[a][b]\n");
    assert_eq!(run(hzksh, &["--norc", "own.sh"], &dir).0, "[a  b]\n");
    let sourced = ". ./b.sh; x='c  d'; printf '[%s]' $x; echo";
    assert_eq!(
        run(hzksh, &["--norc", "-c", sourced], &dir).0,
        "[a][b]\n[c  d]\n"
    );
    // English whatever the machine speaks: `LC_ALL=C` is a choice.
    let english = |args: &[&str]| {
        let output = Command::new(hzksh)
            .args(args)
            .current_dir(&dir)
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            output.status.code(),
        )
    };
    let (report, _) = english(&["doctor", "--script", "b.sh"]);
    assert!(report.contains("b.sh:2: `$x` without quotes"), "{report}");
    let (report, status) = english(&["lint", "b.sh", "own.sh"]);
    assert!(
        report.contains("    fix: \"$x\" keeps it one word"),
        "{report}"
    );
    assert_eq!(status, Some(1));
    std::fs::write(dir.join("loop.sh"), "for i in 1 2\ndo\necho $i\ndone\n").unwrap();
    assert_eq!(
        english(&["fmt", "--check", "loop.sh"]),
        ("loop.sh\n".to_owned(), Some(1))
    );
    assert_eq!(english(&["fmt", "-w", "loop.sh"]).1, Some(0));
    assert_eq!(
        std::fs::read_to_string(dir.join("loop.sh")).unwrap(),
        "for i in 1 2; do\n  echo $i\ndone\n"
    );
    assert_eq!(
        english(&["fmt", "--check", "loop.sh"]),
        (String::new(), Some(0))
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Real scripts of this machine, when it has them: `/etc/profile.d` and
/// nvm's `nvm.sh` give the same status and output as under bash.
#[test]
fn system_scripts_run_like_bash() {
    if !has_bash() {
        return;
    }
    let dir = workdir("system");
    let hzksh = env!("CARGO_BIN_EXE_hzksh");
    let profile = std::fs::read_dir("/etc/profile.d")
        .into_iter()
        .flatten()
        .flatten();
    for entry in profile {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "sh") {
            continue;
        }
        let script = format!(". '{}' >/dev/null 2>&1; echo $?", path.display());
        let ours = run(hzksh, &["--norc", "--posix", "-c", &script], &dir);
        let theirs = run("bash", &["-c", &script], &dir);
        assert_eq!(ours.0, theirs.0, "{}", path.display());
    }
    let nvm = std::env::var("HOME")
        .ok()
        .map(|home| PathBuf::from(home).join(".nvm/nvm.sh"));
    if let Some(nvm) = nvm.filter(|path| path.is_file()) {
        let script = format!(". '{}'; nvm --version; nvm ls --no-colors", nvm.display());
        let ours = run(hzksh, &["--norc", "--posix", "-c", &script], &dir);
        let theirs = run("bash", &["-c", &script], &dir);
        assert_eq!((ours.0, ours.1), (theirs.0, theirs.1), "nvm.sh");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
