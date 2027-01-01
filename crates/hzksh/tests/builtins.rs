//! Builtins that used to panic or answer unlike bash, run through the
//! `hzksh` binary in a scratch directory.
#![allow(clippy::unwrap_used)]

use std::os::unix::ffi::OsStrExt;
use std::process::{Command, Output};

/// An empty directory, also the `HOME` of the shells run in it.
fn scratch(name: &str) -> hzksh_testdir::TempDir {
    let temp = std::env::temp_dir().canonicalize().unwrap();
    let dir = hzksh_testdir::TempDir::at(
        temp.join(format!("hzksh-builtins-{name}-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(dir: &std::path::Path, source: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .current_dir(dir)
        .env("HOME", dir)
        .env("LC_ALL", "C")
        // CI runners set these; the tests' HOME must be the only source.
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_CACHE_HOME")
        .output()
        .unwrap()
}

/// Stdout and status; a panic fails the test.
fn hzksh(source: &str) -> (String, i32) {
    let output = run(&std::env::temp_dir(), source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("panicked"), "{source}: {stderr}");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    (stdout, output.status.code().unwrap_or(-1))
}

fn out(source: &str) -> String {
    hzksh(source).0
}

#[test]
fn getopts_starts_over_on_another_argument_or_a_new_optind() {
    assert_eq!(
        out("getopts ab o -ab; getopts ab o -x 2>&-; echo $o"),
        "?\n"
    );
    assert_eq!(out("getopts ab o -ab; getopts ab o -b; echo $o"), "b\n");
    let function = "f(){ OPTIND=1; getopts ab o \"$@\"; echo $o; }; f -ab; f -ab; f -x 2>&-";
    assert_eq!(out(function), "a\na\n?\n");
    let cluster = "while getopts ab o -ab; do echo $o; done; echo $OPTIND";
    assert_eq!(out(cluster), "a\nb\n2\n");
}

#[test]
fn absurd_times_are_errors_not_panics() {
    for source in [
        "read -t 1e20 x </dev/null",
        "read -t 1e19 x </dev/null",
        "retry -d 99999999999999999999 true",
        "every -n 2 10000000000000000000 true",
        "later 18446744073709551615 true",
        "later 999999999999999999d true",
        "remind 18446744073709551615 x",
    ] {
        assert_eq!(hzksh(source), (String::new(), 1), "{source}");
    }
}

#[test]
fn every_keeps_its_output_where_no_link_can_be_waiting() {
    let dir = scratch("every");
    std::fs::create_dir(dir.join("tmp")).unwrap();
    std::fs::write(dir.join("kept"), "mine\n").unwrap();
    // A link under the name it used to take, `hzksh-every-<pid>`.
    let source = "ln -s \"$HOME/kept\" \"$TMPDIR/hzksh-every-$$\"; every -n 1 0.01 echo over >/dev/null; \
                  echo $?; every 0 true 2>/dev/null; echo $?";
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("TMPDIR", dir.join("tmp"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0\n1\n");
    assert_eq!(std::fs::read_to_string(dir.join("kept")).unwrap(), "mine\n");
    // Its own folder is gone once it ends; only the link is left.
    assert_eq!(std::fs::read_dir(dir.join("tmp")).unwrap().count(), 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_huge_stack_index_is_out_of_range() {
    let source = "pushd /tmp >/dev/null; popd -18446744073709551615";
    assert_eq!(hzksh(source).1, 1);
}

#[test]
fn a_piped_directory_stack_has_no_color() {
    // Not /tmp: it is HOME here when TMPDIR is unset, and then shows as ~.
    let source = "cd /; pushd /usr >/dev/null; dirs | cat; dirs -v | cat; popd | cat";
    assert_eq!(out(source), "/usr /\n 0  /usr\n 1  /\n/\n");
}

#[test]
fn statuses_are_one_byte() {
    assert_eq!(out("f(){ return 256; }; f; echo $?"), "0\n");
    assert_eq!(out("f(){ return -1; }; f; echo $?"), "255\n");
    assert_eq!(out("x=$(exit 300); echo $?"), "44\n");
    assert_eq!(out("(exit 257); echo $?"), "1\n");
}

#[test]
fn read_keeps_escaped_characters_and_joins_lines() {
    assert_eq!(
        out(r#"read a b <<< 'x\ y z'; echo "[$a][$b]""#),
        "[x y][z]\n"
    );
    assert_eq!(
        out(r#"read -r a b <<< 'x\ y z'; echo "[$a][$b]""#),
        "[x\\][y z]\n"
    );
    assert_eq!(
        out(r#"IFS=: read a b <<< 'x\:y:z'; echo "[$a][$b]""#),
        "[x:y][z]\n"
    );
    assert_eq!(out(r#"printf 'a\\\nb\n' | { read x; echo $x; }"#), "ab\n");
    assert_eq!(
        out(r#"printf 'a\\\nb\n' | { read -r x; echo "$x"; }"#),
        "a\\\n"
    );
    assert_eq!(out(r#"read -n 2 x <<< 'a\bc'; echo $x"#), "ab\n");
}

#[test]
fn read_fails_on_a_line_without_its_end() {
    assert_eq!(out("printf abc | { read x; echo $? $x; }"), "1 abc\n");
    let lines = r"printf 'a\nb' | while read l; do echo $l; done";
    assert_eq!(out(lines), "a\n");
}

#[test]
fn local_without_a_value_is_unset() {
    assert_eq!(out("f(){ local x; [ -v x ] && echo set; }; f"), "");
    let kept = "x=g; f(){ local x; echo ${x-unset}; x=1; local x; echo $x; }; f; echo $x";
    assert_eq!(out(kept), "unset\n1\ng\n");
}

#[test]
fn printf_rejects_what_does_not_fit_an_int() {
    // A `*` argument that large is warned about and ignored, as in bash.
    for (source, shown) in [
        ("printf '%*d\\n' 99999999999 1", "1\n"),
        ("printf '%.*f\\n' 99999999999 1", "1.000000\n"),
    ] {
        assert_eq!(hzksh(source), (shown.to_owned(), 1), "{source}");
    }
    for source in [
        "printf '%99999999999d\\n' 1",
        "printf '%.99999999999f\\n' 1",
    ] {
        assert_eq!(hzksh(source), (String::new(), 1), "{source}");
    }
    // Past what Rust's `format!` takes: still printed.
    for (format, length) in [
        ("%.70000f", 70002),
        ("%.70000e", 70006),
        ("%.70000d", 70000),
    ] {
        assert_eq!(
            out(&format!("printf '{format}' 1")).len(),
            length,
            "{format}"
        );
    }
    assert_eq!(out("printf '%#.70000g' 1").len(), 70001);
}

#[test]
fn trash_keeps_names_that_are_not_utf8() {
    let dir = scratch("bytes");
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9");
    std::fs::write(dir.join(name), "x").unwrap();
    assert!(run(&dir, "trash $'caf\\xe9'").status.success());
    assert!(dir.join(".local/share/Trash/files").join(name).exists());
    let record = std::ffi::OsStr::from_bytes(b"caf\xe9.trashinfo");
    let info = dir.join(".local/share/Trash/info").join(record);
    assert!(std::fs::read_to_string(info).unwrap().contains("/caf%E9\n"));
    assert!(run(&dir, "trash restore $'caf\\xe9'").status.success());
    assert!(dir.join(name).exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn builtins_take_names_that_are_not_utf8() {
    let dir = scratch("names");
    let source = "d=$'d\\xe9'; mkdir $d; pushd $d >/dev/null && echo in; popd >/dev/null; \
                  : > $'o\\xe9'; touch -d 2000-01-01 $'o\\xe9'; : > new; \
                  [ new -nt $'o\\xe9' ] && [ $'o\\xe9' -ot new ] && echo newer; \
                  export V=$'\\xe9'; exec /bin/sh -c 'printf %s%s \"$1\" \"$V\"' sh $'\\xe9'";
    let output = run(&dir, source);
    assert_eq!(output.stdout, b"in\nnewer\n\xe9\xe9");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn trash_refuses_the_current_directory_and_what_holds_it() {
    let dir = scratch("dots");
    let here = dir.join("a/b");
    std::fs::create_dir_all(&here).unwrap();
    std::os::unix::fs::symlink(&here, dir.join("link")).unwrap();
    let full = format!("trash '{}'", dir.join("a").display());
    for source in [
        "trash .",
        "trash ..",
        "trash ./",
        "trash ../b",
        "trash ../../link/..",
        full.as_str(),
    ] {
        assert_eq!(run(&here, source).status.code(), Some(1), "{source}");
        assert!(here.is_dir(), "{source}");
    }
    // `link/../x` is the `x` beside what the link points to.
    std::fs::write(dir.join("x"), "beside the link").unwrap();
    std::fs::write(dir.join("a/x"), "beside the target").unwrap();
    assert!(run(&dir, "trash link/../x").status.success());
    assert!(dir.join("x").exists() && !dir.join("a/x").exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn codec_jwt_and_ts_need_no_other_program() {
    let dir = scratch("codec");
    let source = "PATH=/nonexistent; codec b64 'hi there'; printf 'hi\\n' | codec hex; \
        codec -d b64url aGk_; echo; codec url 'a b'; codec -d hex zz; echo \"status $?\"";
    let output = run(&dir, source);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "aGkgdGhlcmU=\n6869\nhi?\na%20b\nstatus 1\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("codec: not hex"));
    // {"alg":"none"} . {"exp":1000,"sub":"x"} . signature
    let token = "eyJhbGciOiJub25lIn0.eyJleHAiOjEwMDAsInN1YiI6IngifQ.c2ln";
    let (shown, status) = hzksh(&format!("TZ=UTC jwt {token}"));
    assert_eq!(status, 0);
    assert!(shown.contains("\"alg\": \"none\""), "{shown}");
    assert!(
        shown.contains("exp  1970-01-01 00:16:40 UTC  (expired "),
        "{shown}"
    );
    assert!(shown.ends_with(
        "the signature was not verified: anyone can write a token that reads like this\n"
    ));
    assert_eq!(hzksh("jwt nope 2>/dev/null").1, 1);
    let (shown, status) = hzksh("TZ=UTC ts 1767000000123");
    assert_eq!(status, 0);
    assert!(shown.starts_with("seconds       1767000000\nmilliseconds  1767000000000\nlocal         2025-12-29 09:20:00 UTC\n"), "{shown}");
    assert_eq!(hzksh("ts 'next week' 2>/dev/null").1, 1);
}

#[test]
fn meter_passes_the_data_on_unchanged() {
    let dir = scratch("meter");
    let big: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    std::fs::write(dir.join("data"), &big).unwrap();
    let output = run(
        &dir,
        "meter data > copy; cat data | meter -l | cat > piped; meter missing",
    );
    assert_eq!(std::fs::read(dir.join("copy")).unwrap(), big);
    assert_eq!(std::fs::read(dir.join("piped")).unwrap(), big);
    // Away from a terminal nothing is drawn: only the error of the missing file.
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("meter: missing: "), "{stderr}");
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn loc_counts_by_language_and_follows_gitignore() {
    let dir = scratch("loc");
    for (name, text) in [
        ("src/main.rs", "// hi\nfn main() {}\n\n"),
        ("src/lib.rs", "/* a\n b */\npub fn f() {}\n"),
        ("build/out.rs", "fn generated() {}\n"),
        ("tool.py", "# x\nprint(1)\n"),
        (".hidden/x.rs", "fn hidden() {}\n"),
        (".gitignore", "build/\n"),
    ] {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    // Outside a repository: every file, hidden folders left out.
    let (json, status) = {
        let output = run(&dir, "loc --json");
        (
            String::from_utf8_lossy(&output.stdout).into_owned(),
            output.status.code(),
        )
    };
    assert_eq!(status, Some(0));
    assert!(json.contains(r#""code":3"#), "{json}");
    let git = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status();
    if git.is_ok_and(|status| status.success()) {
        let output = run(&dir, "loc");
        let table = String::from_utf8_lossy(&output.stdout);
        let lines: Vec<&str> = table.lines().collect();
        assert_eq!(lines[0], "language  files  code  comment  blank", "{table}");
        // git lists the hidden folder's file too; not what .gitignore names.
        assert_eq!(lines[1], "Rust          3     3        3      1", "{table}");
        assert_eq!(lines[2], "Python        1     1        1      0", "{table}");
        assert_eq!(lines[3], "total         4     4        4      1", "{table}");
    }
    assert_eq!(run(&dir, "loc nope").status.code(), Some(1));
}

#[test]
fn hdiff_compares_files_and_reads_unified_diffs() {
    let dir = scratch("hdiff");
    std::fs::write(dir.join("old"), "one\ntwo\nthree\n").unwrap();
    std::fs::write(dir.join("new"), "one\n2\nthree\n").unwrap();
    let output = run(
        &dir,
        "hdiff -w 60 old new; echo \"status $?\"; hdiff old old; echo \"same $?\"",
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "old → new\n1 1   one\n2   - two\n  2 + 2\n3 3   three\nstatus 1\nsame 0\n"
    );
    let unified = "printf -- '--- a/f\\n+++ b/f\\n@@ -1 +1 @@\\n-a\\n+b\\n' | hdiff -u -w 60";
    assert_eq!(
        String::from_utf8_lossy(&run(&dir, unified).stdout),
        "f\n1   - a\n  1 + b\n"
    );
    assert_eq!(
        run(&dir, "hdiff old nope 2>/dev/null").status.code(),
        Some(2)
    );
    // `[diff] git_pager` makes git page diffs through hdiff, in this shell.
    let config = dir.join(".config/hzksh");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[diff]\ngit_pager = true\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args([
            "-i",
            "-c",
            "echo $GIT_CONFIG_COUNT $GIT_CONFIG_KEY_0 $GIT_CONFIG_KEY_1",
        ])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("LC_ALL", "C")
        .env("XDG_CONFIG_HOME", dir.join(".config"))
        .env_remove("GIT_CONFIG_COUNT")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).lines().last(),
        Some("2 pager.diff pager.show")
    );
}

#[test]
fn replace_writes_only_with_yes_away_from_a_terminal() {
    let dir = scratch("replace");
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("x"), "foo\n").unwrap();
    let output = run(&work, "replace foo bar | cat; echo \"status $?\"");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "x:1:bar\nstatus 0\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("-y replaces without asking"));
    assert_eq!(std::fs::read_to_string(work.join("x")).unwrap(), "foo\n");
    let output = run(&work, "replace '(' y x");
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("column 1"));
    assert_eq!(run(&work, "replace nada x").status.code(), Some(1));
    assert_eq!(run(&work, "replace a b nope").status.code(), Some(2));
    assert_eq!(run(&work, "replace a").status.code(), Some(2));
    assert_eq!(run(&work, "replace -y foo bar x").status.code(), Some(0));
    assert_eq!(std::fs::read_to_string(work.join("x")).unwrap(), "bar\n");
}

#[test]
fn color_shows_a_color_in_every_notation() {
    let dir = scratch("color");
    let output = run(
        &dir,
        "color '#ff8800'; color theme | head -1; color nope; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "#ff8800\nrgb(255, 136, 0)\nhsl(32, 100%, 50%)\noklch(0.744 0.181 56.5)\n256: 208 (#ff8700)\nok               76 (#5fd700)\nstatus 1\n"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("color: not a color: nope"));
}

#[test]
fn rx_shows_groups_replacements_and_where_a_pattern_breaks() {
    let dir = scratch("rx");
    let output = run(
        &dir,
        "printf 'k=1\\nnone\\n' | rx -r '<$1>' '(?<key>\\w)=\\d'; rx 'a(b' x; echo \"status $?\"; rx z abc; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "k=1\n  [0..3] \"k=1\"\n    1 key \"k\"\n  → <k>\nstatus 1\nstatus 1\n"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("rx: not a valid pattern at column 2: unclosed group\n  a(b\n   ^"),
        "{stderr}"
    );
    assert!(stderr.contains("rx: no match"), "{stderr}");
}

#[test]
fn suggest_prints_free_abbreviations_for_repeated_lines_and_writes_nothing_piped() {
    use reedline::{History, HistoryItem, SqliteBackedHistory};
    let dir = scratch("suggest");
    let data = dir.join(".local/share/hzksh");
    std::fs::create_dir_all(&data).unwrap();
    let mut history = SqliteBackedHistory::with_file(data.join("history.db"), None, None).unwrap();
    for _ in 0..4 {
        for line in [
            "docker compose logs -f api",
            "git status --short --branch",
            "ls",
        ] {
            history.save(HistoryItem::from_command_line(line)).unwrap();
        }
    }
    history
        .save(HistoryItem::from_command_line("cargo build --release"))
        .unwrap();
    drop(history);
    let rc = "alias dclfa=ls\nabbr gs 'git status --short --branch'\n";
    std::fs::write(dir.join(".hzkshrc"), rc).unwrap();
    let bin = env!("CARGO_BIN_EXE_hzksh");
    let output = run(&dir, &format!("{bin} suggest --min 3 </dev/null"));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "abbr dclfa2 'docker compose logs -f api'  # run 4 times\n",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(std::fs::read_to_string(dir.join(".hzkshrc")).unwrap(), rc);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sysinfo_prints_a_card_and_json() {
    let dir = scratch("sysinfo");
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args([
            "--norc",
            "-c",
            "sysinfo | sed -n 2p; sysinfo | grep -c '^shell  *hzksh'; sysinfo --json | grep -c '\"memory_total\"'; sysinfo -x; echo \"status $?\"",
        ])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("LC_ALL", "C")
        .env("USER", "me")
        .env_remove("XDG_DATA_HOME")
        .env_remove("WSL_DISTRO_NAME")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let lines: Vec<&str> = stdout.lines().collect();
    assert!(lines[0].starts_with("────────"), "{stdout}");
    assert_eq!(lines[1..], ["1", "1", "status 1"], "{stdout}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn otp_keeps_the_secret_in_the_keyring_and_prints_codes() {
    let dir = scratch("otp");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // A keyring that keeps each value in a file; only shell builtins, so
    // PATH needs nothing else.
    let tool = bin.join("secret-tool");
    std::fs::write(
        &tool,
        "#!/bin/sh\ncase \"$1\" in\n  store) IFS= read -r v; printf '%s' \"$v\" > \"$HOME/kept-$5\" ;;\n  lookup) IFS= read -r v < \"$HOME/kept-$3\"; printf '%s\\n' \"$v\" ;;\nesac\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args([
            "--norc",
            "-c",
            "printf 'JBSWY3DPEHPK3PXP\\n' | otp add GitHub; otp github; otp; otp nope; echo \"status $?\"",
        ])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("PATH", &bin)
        .env("LC_ALL", "C")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_DATA_HOME")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4, "{stdout}{stderr}");
    assert_eq!(lines[0], "otp: saved github; otp github shows its code");
    assert!(
        lines[1].len() == 6 && lines[1].chars().all(|c| c.is_ascii_digit()),
        "{stdout}"
    );
    assert_eq!(lines[2..], ["github", "status 1"]);
    assert!(stderr.contains("otp: no code named nope"), "{stderr}");
    let config = std::fs::read_to_string(dir.join(".config/hzksh/config.toml")).unwrap();
    assert!(config.contains("OTP_GITHUB = \"secret-tool lookup hzksh-otp github\""));
    assert!(!config.contains("JBSWY3DPEHPK3PXP") && !stderr.contains("JBSWY3DPEHPK3PXP"));
    assert!(
        std::fs::read_to_string(dir.join("kept-github"))
            .unwrap()
            .starts_with("otpauth://totp/github?secret=JBSWY3DPEHPK3PXP&")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn net_lists_loopback_and_asks_only_the_configured_address() {
    let dir = scratch("net");
    let config = dir.join(".config/hzksh");
    std::fs::create_dir_all(&config).unwrap();
    // Port 9 (discard) on this machine: nothing goes out to the network.
    std::fs::write(
        config.join("config.toml"),
        "[net]\npublic_ip_url = \"http://127.0.0.1:9/\"\n",
    )
    .unwrap();
    let output = run(
        &dir,
        "net | grep -c '^lo  *up'; net --public >/dev/null; echo \"status $?\"; PATH=/nonexistent net bogus; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "1\nstatus 1\nstatus 1\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("net: http://127.0.0.1:9/ did not answer with an address"),
        "{stderr}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cal_shows_a_month_and_hands_other_options_to_the_system_cal() {
    let dir = scratch("cal");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("cal");
    std::fs::write(&fake, "#!/bin/sh\necho \"system cal $*\"\n").unwrap();
    std::fs::set_permissions(&fake, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let source = format!(
        "LC_ALL= LC_TIME=de_DE.UTF-8 cal 3 2027; PATH={}; cal -j 2027; cal 13 2027; echo \"status $?\"",
        bin.display()
    );
    let output = run(&dir, &source);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with("     March 2027\nMo Tu We Th Fr Sa Su\n 1  2  3  4  5  6  7\n"),
        "{stdout}"
    );
    assert!(stdout.contains("system cal -j 2027\n"), "{stdout}");
    assert!(stdout.ends_with("status 1\n"), "{stdout}");
}

#[test]
fn new_makes_files_from_templates_and_never_overwrites() {
    let dir = scratch("new");
    let output = run(
        &dir,
        "new run.sh index.html notes.txt; echo \"status $?\"; echo changed >> run.sh; new run.sh; echo \"status $?\"",
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "created run.sh from the sh template\ncreated index.html from the html template\ncreated notes.txt, empty: no template for it\nstatus 0\nstatus 1\n"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("new: run.sh already exists; it was left as it is")
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("run.sh")).unwrap(),
        "#!/bin/sh\nset -eu\n\nchanged\n"
    );
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(dir.join("run.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o100, 0o100);
    assert!(
        std::fs::read_to_string(dir.join("index.html"))
            .unwrap()
            .contains("<title>index</title>")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disks_runs_and_takes_no_argument() {
    let dir = scratch("disks");
    // What is mounted depends on the machine (a container's / is an
    // overlay, left out): the listing itself is tested on a fake root.
    let output = run(
        &dir,
        "disks >/dev/null; echo \"status $?\"; disks x; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout, "status 0\nstatus 1\n");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn conv_turns_toml_yaml_json_and_env_into_each_other() {
    let dir = scratch("conv");
    std::fs::write(
        dir.join("config.toml"),
        "name = \"web\"\n[server]\nport = 80\n",
    )
    .unwrap();
    std::fs::write(dir.join("bad.yaml"), "a: 1\nb: &x 2\n").unwrap();
    let output = run(
        &dir,
        "conv config.toml -t yaml; printf '{\"a\": [1, 2]}' | conv -f json -t toml; printf 'K=v\\n' | conv -f env -t json; conv bad.yaml -t json; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout,
        "name: web\nserver:\n  port: 80\na = [1, 2]\n{\n  \"K\": \"v\"\n}\nstatus 1\n"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("conv: bad.yaml:2:4: anchors and aliases are not supported"),
        "{stderr}"
    );
}

/// A free local port, released again.
fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

fn alive(pid: &str) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[test]
fn tunnels_run_ssh_in_the_background_and_close_with_the_shell() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("tunnel");
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    // A fake ssh: writes its pid by local port and waits, never connects.
    let ssh = bin.join("ssh");
    std::fs::write(
        &ssh,
        "#!/bin/sh\nfor a; do case $a in *:localhost:*) p=${a%%:*};; esac; done\n\
         echo \"$@\" >\"$HOME/args-$p\"; echo $$ >\"$HOME/pid-$p\"\n\
         case \" $* \" in *' fail '*) echo 'Permission denied (publickey).' >&2; exit 255;; esac\n\
         exec sleep 30\n",
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink("/usr/bin/sleep", bin.join("sleep")).unwrap();
    let (a, b, c) = (free_port(), free_port(), free_port());
    let source = format!(
        "tunnel {a}:5432@db; tunnel {b}:80@me@web --keep; tunnel {c}@db; tunnel list; \
         tunnel close 3; tunnel close 9; echo \"status $?\"; tunnel 1@fail; echo \"status $?\""
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", &source])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("PATH", &bin)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let read = |name: String| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let (pid_a, pid_b, pid_c) = (
        read(format!("pid-{a}")),
        read(format!("pid-{b}")),
        read(format!("pid-{c}")),
    );
    let kept = alive(pid_b.trim());
    if kept {
        let _ = Command::new("/bin/kill").arg(pid_b.trim()).status();
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.contains(&format!("tunnel 1: localhost:{a} -> db:5432\n")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("tunnel 2: localhost:{b} -> me@web:80\n")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("tunnel 3: localhost:{c} -> db:{c}  ")),
        "{stdout}"
    );
    assert!(stdout.contains("(kept after exit)\n"), "{stdout}");
    assert!(
        stdout.contains("tunnel 3 closed\nstatus 1\nstatus 1\n"),
        "{stdout}"
    );
    assert!(stderr.contains("tunnel: no tunnel 9"), "{stderr}");
    assert!(
        stderr.contains("tunnel: ssh to fail ended: Permission denied (publickey)."),
        "{stderr}"
    );
    assert_eq!(
        read(format!("args-{a}")).trim(),
        format!("-N -o ExitOnForwardFailure=yes -o BatchMode=yes -L {a}:localhost:5432 -- db")
    );
    assert!(!pid_a.is_empty() && !pid_c.is_empty() && !pid_b.is_empty());
    assert!(!alive(pid_a.trim()), "tunnel 1 outlived the shell");
    assert!(!alive(pid_c.trim()), "tunnel 3 was not closed");
    assert!(kept, "the --keep tunnel did not outlive the shell");
    let _ = std::fs::remove_dir_all(dir);
}

/// Answers one request on a local port with what it got: method, path,
/// headers and body.
fn echo_server() -> (u16, std::thread::JoinHandle<String>) {
    use std::io::{BufRead, Read, Write};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        // One request only: a second one is refused, not left in the backlog.
        drop(listener);
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if line == "\r\n" || line.is_empty() {
                break;
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body = String::from_utf8(body).unwrap();
        let first = head.lines().next().unwrap_or_default().to_owned();
        let answer = format!("{{\"got\":\"{first}\",\"body\":{body}}}");
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        )
        .unwrap();
        head + &body
    });
    (port, handle)
}

#[test]
fn http_builds_json_and_headers_for_curl_and_prints_the_body() {
    let curl = ["/usr/bin/curl", "/bin/curl"]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists());
    let Some(curl) = curl else {
        eprintln!("no curl here: skipped");
        return;
    };
    let dir = scratch("http");
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(curl, bin.join("curl")).unwrap();
    let (port, server) = echo_server();
    let source = format!(
        "http PUT :{port}/api?x=1 a=1 b:=2 q==two\\ words X-Token:'Bearer abc'; echo \"status $?\"; \
         http --last 2>&1; echo \"status $?\""
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", &source])
        .current_dir(&dir)
        .env_clear()
        .env("HOME", &dir)
        .env("PATH", &bin)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let seen = server.join().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Piped: the body only, as it came.
    assert!(
        stdout.starts_with(
            "{\"got\":\"PUT /api?x=1&q=two%20words HTTP/1.1\",\"body\":{\"a\":\"1\",\"b\":2}}status 0\n"
        ),
        "{stdout}"
    );
    assert!(seen.contains("X-Token: Bearer abc\r\n"), "{seen}");
    assert!(
        seen.contains("Content-Type: application/json\r\n"),
        "{seen}"
    );
    // The server is gone: curl fails and its message shows.
    assert!(stdout.contains("curl: (7)"), "{stdout}");
    assert!(!stdout.ends_with("status 0\n"), "{stdout}");
    let _ = std::fs::remove_dir_all(dir);
}

/// `notifs` lists what timer, remind and later said, newest first, with
/// the status of a later command; nothing reaches the desktop (no
/// notify-send on the PATH, not WSL) and the file stays under HOME.
#[test]
fn notifs_lists_the_notices_newest_first() {
    let dir = scratch("notifs");
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(which("sleep"), bin.join("sleep")).unwrap();
    let source = "builtin timer --now --from 'timer 1m tea' tea 2>/dev/null; \
                  builtin remind --now --from 'remind 5m call' call 2>/dev/null; \
                  later 1s '(exit 3)' >/dev/null; wait; notifs";
    let output = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("PATH", &bin)
        .env("LC_ALL", "C")
        .env_remove("XDG_STATE_HOME")
        .env_remove("WSL_DISTRO_NAME")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let kept = std::fs::read_to_string(dir.join(".local/state/hzksh/notifs")).unwrap_or_default();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert!(lines[0].ends_with("later       3  (exit 3)"), "{stdout}");
    assert!(lines[1].ends_with("remind      -  call"), "{stdout}");
    assert!(lines[2].ends_with("timer       -  tea"), "{stdout}");
    assert!(kept.contains("\ttimer 1m tea\t"), "{kept}");
    assert!(kept.contains("\tlater 1s '(exit 3)'\t"), "{kept}");
}

/// Where `name` is on this machine, for a fake PATH that holds only it.
fn which(name: &str) -> std::path::PathBuf {
    ["/usr/bin", "/bin"]
        .iter()
        .map(|dir| std::path::Path::new(dir).join(name))
        .find(|path| path.exists())
        .unwrap()
}

#[test]
fn sql_queries_csv_json_and_sqlite_files_without_changing_them() {
    let dir = scratch("sql");
    std::fs::write(
        dir.join("sales.csv"),
        "region,total\nsouth,10\nnorth,5\nsouth,2.5\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("people.json"),
        "[{\"name\":\"ana\",\"region\":\"south\"}]",
    )
    .unwrap();
    // sql opens SQLite files read-only, so the test makes this one itself.
    let db = rusqlite::Connection::open(dir.join("app.db")).unwrap();
    db.execute_batch("CREATE TABLE users (name TEXT, age INTEGER); INSERT INTO users VALUES ('ana', 30), ('bia', 41);")
        .unwrap();
    drop(db);
    let before = std::fs::read(dir.join("app.db")).unwrap();
    let output = run(
        &dir,
        "sql sales.csv 'select region, sum(total) as t from sales group by 1 order by 1' --csv; \
         sql app.db people.json 'select u.name, u.age, p.region from users u join people p on p.name = u.name' --json; \
         echo 'select count(*) as n from users' | sql app.db; \
         sql app.db 'delete from users'; echo \"status $?\"; sql nope.csv 'select 1'; echo \"status $?\"",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with(
            "region,t\nnorth,5\nsouth,12.5\n[\n  {\n    \"name\": \"ana\",\n    \"age\": 30,\n    \"region\": \"south\"\n  }\n]\nn\n2\nstatus 1\nstatus 1\n"
        ),
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("readonly"), "{stderr}");
    assert!(stderr.contains("sql: nope.csv: no such file"), "{stderr}");
    assert_eq!(std::fs::read(dir.join("app.db")).unwrap(), before);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cheat_prints_built_in_your_own_and_snippet_examples() {
    let dir = scratch("cheat");
    std::fs::create_dir_all(dir.join(".config/hzksh/cheats")).unwrap();
    std::fs::write(
        dir.join(".config/hzksh/cheats/tar"),
        "tar -cf - dir | ssh host tar -xf -  # copy a folder over ssh\n# helm\nhelm list -A\treleases\n",
    )
    .unwrap();
    std::fs::write(
        dir.join(".config/hzksh/snippets.toml"),
        "tx = \"tar -xf {{file:a.tar}}\"\n",
    )
    .unwrap();
    let output = run(
        &dir,
        "cheat tar; echo \"status $?\"; cheat helm; cheat nope-cmd; echo \"status $?\"; cheat | grep -cx 'docker compose'",
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.starts_with(
            "# tar\ntar -cf - dir | ssh host tar -xf -  # copy a folder over ssh\ntar -xf a.tar  # snip tx\ntar -czf archive.tar.gz dir/  # make a .tar.gz of a folder\n"
        ),
        "{stdout}"
    );
    assert!(
        stdout.contains("status 0\n# helm\nhelm list -A  # releases\nstatus 1\n1\n"),
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cheat: no examples for nope-cmd"),
        "{stderr}"
    );
    let pt = Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", "cheat rsync | head -n 2"])
        .current_dir(&dir)
        .env("HOME", &dir)
        .env("LANG", "pt_BR.UTF-8")
        .env("LC_ALL", "pt_BR.UTF-8")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&pt.stdout),
        "# rsync\nrsync -avz src/ user@host:/srv/app/  # sincroniza uma pasta com um host\n"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn freq_counts_equal_lines() {
    assert_eq!(
        hzksh("printf 'b\\na\\nb\\n' | freq"),
        ("2\tb\n1\ta\n".to_string(), 0)
    );
    assert_eq!(
        hzksh("printf 'a\\nb\\n' | freq -n 1"),
        ("1\ta\n".to_string(), 0)
    );
    assert_eq!(hzksh("true | freq"), (String::new(), 1));
    assert_eq!(hzksh("freq -n 0 </dev/null"), (String::new(), 2));
}

#[test]
fn dupes_lists_files_with_the_same_content() {
    let dir = scratch("dupes");
    std::fs::create_dir_all(dir.join("in/sub")).unwrap();
    std::fs::create_dir_all(dir.join("alone")).unwrap();
    std::fs::write(dir.join("in/a"), "same").unwrap();
    std::fs::write(dir.join("in/sub/b"), "same").unwrap();
    std::fs::write(dir.join("alone/c"), "same").unwrap();
    let listed = |source: &str| {
        let output = run(&dir, source);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        (stdout, output.status.code())
    };
    assert_eq!(
        listed("dupes in"),
        ("in/a\nin/sub/b\n".to_string(), Some(0))
    );
    assert_eq!(listed("cd in; dupes"), ("a\nsub/b\n".to_string(), Some(0)));
    assert_eq!(listed("dupes alone"), (String::new(), Some(1)));
    assert_eq!(listed("dupes -x"), (String::new(), Some(2)));
    let missing = run(&dir, "dupes nowhere");
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("is not a folder"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dirdiff_lists_what_differs_between_two_folders() {
    let dir = scratch("dirdiff");
    std::fs::create_dir_all(dir.join("a/gone")).unwrap();
    std::fs::create_dir_all(dir.join("b")).unwrap();
    std::fs::write(dir.join("a/f"), "one").unwrap();
    std::fs::write(dir.join("b/f"), "two").unwrap();
    std::fs::write(dir.join("b/new"), "").unwrap();
    let listed = |source: &str| {
        let output = run(&dir, source);
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        (stdout, output.status.code())
    };
    assert_eq!(
        listed("dirdiff a b"),
        ("~ f\n- gone/\n+ new\n".to_string(), Some(1))
    );
    assert_eq!(listed("dirdiff a a"), (String::new(), Some(0)));
    assert_eq!(listed("dirdiff -q a b"), (String::new(), Some(1)));
    assert_eq!(listed("dirdiff a"), (String::new(), Some(2)));
    let missing = run(&dir, "dirdiff a nowhere");
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("is not a folder"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tree_draws_the_folder() {
    let dir = scratch("tree");
    std::fs::create_dir_all(dir.join("p/src")).unwrap();
    std::fs::write(dir.join("p/src/main.rs"), "").unwrap();
    std::fs::write(dir.join("p/README"), "").unwrap();
    let output = run(&dir, "tree -L 1 p | cat");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "p\n├── src/\n└── README\n"
    );
    let bogus = run(&dir, "PATH=/nowhere; tree --bogus");
    assert_eq!(bogus.status.code(), Some(2));
    let missing = run(&dir, "tree nowhere");
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("is not a folder"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn chars_shows_what_does_not_show() {
    let dir = scratch("chars");
    std::fs::write(dir.join("clean"), "ok\n").unwrap();
    let output = run(&dir, "printf 'a\\r\\nb\\n' | chars");
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "-:1:2: cr\n");
    let clean = run(&dir, "chars clean");
    assert_eq!(clean.status.code(), Some(0));
    assert!(clean.stdout.is_empty());
    let missing = run(&dir, "chars nowhere clean");
    assert_eq!(missing.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("nowhere"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn nums_summarizes_the_numbers() {
    let (out, status) = hzksh("printf '1\\n2\\nx\\n3\\n' | nums 2>&1");
    assert_eq!(status, 0, "{out}");
    assert!(
        out.starts_with("nums: lines without a number, skipped: 1\n"),
        "{out}"
    );
    assert!(
        out.contains("count\t3\n") && out.contains("mean\t2\n"),
        "{out}"
    );
    assert_eq!(hzksh("true | nums"), (String::new(), 1));
    assert_eq!(hzksh("nums a </dev/null"), (String::new(), 2));
}
