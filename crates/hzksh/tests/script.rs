//! Scripts run by the `hzksh` binary: what ends the shell (`set -e`,
//! `exit`, `exec`) or needs its own process (signals, traps).
#![allow(clippy::unwrap_used, clippy::panic)]

/// Runs `source` in a fresh `hzksh -c`, for what ends the shell (`set -e`,
/// `exit` in a trap) or touches signals. Returns stdout and the status.
fn hzksh(source: &str) -> (String, i32) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    (stdout, output.status.code().unwrap_or(-1))
}

#[test]
fn set_e_stops_on_failures_outside_conditions() {
    let (out, status) = hzksh("set -e; echo a; false; echo no");
    assert_eq!((out.as_str(), status), ("a\n", 1));
    let exempt = "set -e; false || true; if false; then :; fi; ! false; false && x; \
                  f(){ false; }; f || echo f; echo ok";
    assert_eq!(hzksh(exempt), ("f\nok\n".into(), 0));
    assert_eq!(hzksh("set -e; z=$(false); echo no").1, 1);
}

#[test]
fn pipefail_takes_the_last_failure() {
    assert_eq!(hzksh("false | true; echo $?").0, "0\n");
    assert_eq!(hzksh("set -o pipefail; false | true; echo $?").0, "1\n");
}

#[test]
fn set_u_rejects_unset_variables_but_not_defaults() {
    let (out, status) = hzksh("set -u; echo ${HZ_NOPE:-d}; echo $HZ_NOPE; echo no");
    assert_eq!((out.as_str(), status), ("d\n", 1));
}

#[test]
fn set_strict_mode_header_stops_at_the_first_failure() {
    let (out, status) = hzksh("set -Eeuo pipefail; echo $-; false; echo x");
    assert_eq!((out.as_str(), status), ("euEc\n", 1));
    let (out, status) = hzksh("set -Eeuo pipefail; false | true; echo after");
    assert_eq!((out.as_str(), status), ("", 1));
}

#[test]
fn set_a_exports_what_is_assigned() {
    let script = "set -a; HZ_A=1; read HZ_B <<<2; for HZ_C in 3; do :; done; \
        set +a; HZ_D=4; env | grep '^HZ_[ABCD]=' | sort";
    assert_eq!(hzksh(script).0, "HZ_A=1\nHZ_B=2\nHZ_C=3\n");
}

#[test]
fn set_plus_o_prints_commands_that_restore_the_options() {
    let script = "o=$(set +o); set -e; set -o pipefail; eval \"$o\"; \
        echo \"[$-]\"; set -o | grep -E 'pipefail|allexport|errtrace'";
    assert_eq!(
        hzksh(script).0,
        "[c]\npipefail    off\nallexport   off\nerrtrace    off\n"
    );
}

#[test]
fn err_reaches_functions_and_substitutions_only_with_set_e_upper() {
    let trap = "trap 'echo ERR' ERR; f() { false; echo in; }; g() { false; }; ";
    let run = |rest: &str| hzksh(&format!("{trap}{rest}")).0;
    assert_eq!(run("f; g"), "in\nERR\n");
    assert_eq!(run("x=$(false; echo in); echo $x"), "in\n");
    assert_eq!(run("set -E; f; g"), "ERR\nin\nERR\nERR\n");
    assert_eq!(run("set -E; x=$(false; echo in); echo $x"), "ERR\nin\n");
    let own = "h() { trap 'echo own' ERR; false; echo in; }; h";
    assert_eq!(hzksh(own).0, "own\nin\n");
}

#[test]
fn an_exit_trap_set_in_a_subshell_runs_when_it_ends() {
    let script = "( trap 'echo A' EXIT; echo in ); ( trap 'echo B' EXIT; exit 2 ); echo $?; \
        ( trap 'echo C $?' EXIT; false ); { trap 'echo E' EXIT; echo p; } | cat; echo end";
    assert_eq!(hzksh(script).0, "in\nA\nB\n2\nC 1\np\nE\nend\n");
    assert_eq!(hzksh("{ trap 'echo X' EXIT; } & wait").0, "X\n");
    assert_eq!(hzksh("( trap 'exit 7' EXIT ); echo $?").0, "7\n");
    assert_eq!(hzksh("trap 'echo bye' EXIT; ( : ); echo a").0, "a\nbye\n");
    let script = "echo $(trap 'echo D' EXIT; echo v)";
    assert_eq!(hzksh(script).0, "v D\n");
}

#[test]
fn a_subshell_starts_without_the_traps_outside() {
    let trap = "trap 'echo ERR' ERR; ( false; echo sub )";
    assert_eq!(hzksh(trap).0, "sub\n");
    assert_eq!(hzksh(&format!("set -E; {trap}")).0, "ERR\nsub\n");
    let ignored = "trap '' USR1; ( kill -USR1 $BASHPID; echo alive )";
    assert_eq!(hzksh(ignored).0, "alive\n");
    let listed = "trap 'echo x' USR1; trap | cat";
    assert_eq!(hzksh(listed).0, "trap -- 'echo x' USR1\n");
}

#[test]
fn local_dash_gives_the_set_options_back() {
    let script = "f() { local -; set -e; echo \"in $-\"; }; f; echo \"out $-\"";
    assert_eq!(hzksh(script).0, "in ec\nout c\n");
    let script = "f() { local -; set -u +e -o pipefail; shopt -s nullglob; }; set -e; f; \
        echo $-; set -o | grep -E 'nounset|pipefail'; shopt nullglob";
    assert_eq!(
        hzksh(script).0,
        "ec\nnounset     off\npipefail    off\nnullglob        on\n"
    );
    let script = "g() { local -; set -u; }; f() { set -f; g; echo $-; }; f";
    assert_eq!(hzksh(script).0, "fc\n");
    assert_eq!(hzksh("local -").1, 1);
}

#[test]
fn return_at_the_top_of_an_executed_script_is_an_error() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-return-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str| {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    };
    let probe = write(
        "s.sh",
        "if (return 0 2>/dev/null); then echo sourced; else echo run; fi\n",
    );
    let lib = write("lib.sh", "echo lib; return 0; echo no\n");
    let main = write(
        "main.sh",
        &format!("echo a\nreturn 3\n. {lib}\nf() {{ return 5; }}; f; echo $?\n"),
    );
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .args(args)
            .env("HOME", &*dir)
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&output.stdout).into_owned();
        (out, output.status.code())
    };
    assert_eq!(run(&[&probe]).0, "run\n");
    assert_eq!(run(&["-c", &format!(". {probe}")]).0, "sourced\n");
    assert_eq!(run(&[&main]), ("a\nlib\n5\n".to_owned(), Some(0)));
    assert_eq!(run(&["--posix", &main]), ("a\n".to_owned(), Some(2)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn traps_run_on_err_exit_and_signals() {
    let (out, status) = hzksh("trap 'echo bye $?' EXIT; trap 'echo err' ERR; false; exit 4");
    assert_eq!((out.as_str(), status), ("err\nbye 4\n", 4));
    let (out, status) = hzksh("trap 'echo caught; exit 3' INT; kill -INT $$; echo no");
    assert_eq!((out.as_str(), status), ("caught\n", 3));
    assert_eq!(
        hzksh("trap 'echo u' USR1; kill -USR1 $$; echo after").0,
        "u\nafter\n"
    );
    let (out, _) = hzksh("trap 'echo x' INT TERM; trap - INT; trap");
    assert_eq!(out, "trap -- 'echo x' TERM\n");
    assert_eq!(hzksh("trap x BOGUS").1, 1);
}

/// The signals a program was started ignoring, from its `SigIgn` line.
fn ignored_in_child(source: &str) -> u64 {
    let (out, _) = hzksh(source);
    let mask = out.trim().strip_prefix("SigIgn:").unwrap().trim();
    u64::from_str_radix(mask, 16).unwrap()
}

/// `readonly -p NAME` makes NAME read-only and prints nothing, set or not,
/// as in bash; only `readonly -p` alone lists.
#[test]
fn readonly_p_with_names_marks_them_and_succeeds() {
    let (out, status) = hzksh("readonly -p NOPE; echo rc=$?; (NOPE=1) 2>/dev/null; echo set=$?");
    assert_eq!((out.as_str(), status), ("rc=0\nset=1\n", 0));
    let (out, _) = hzksh("X=1; readonly -p X; echo rc=$?; readonly -p | grep -w X");
    assert_eq!(out, "rc=0\ndeclare -r X=\"1\"\n");
    let (out, _) = hzksh("readonly R=1; readonly -p R; echo rc=$?");
    assert_eq!(out, "rc=0\n");
}

/// A trap on `SIGTTOU` runs when the signal comes.
#[test]
fn a_ttou_trap_runs_on_the_signal() {
    let (out, status) = hzksh("trap 'echo got' TTOU; kill -TTOU $$; echo after");
    assert_eq!((out.as_str(), status), ("got\nafter\n", 0));
}

#[test]
fn pipe_and_stop_signals_can_be_trapped_and_an_ignored_one_holds_in_children() {
    for name in [
        "PIPE", "TSTP", "CONT", "TTIN", "TTOU", "XFSZ", "SIGPIPE", "13", "SIGTTOU", "22",
    ] {
        let (out, status) = hzksh(&format!("trap '' {name}; trap -p"));
        assert_eq!(status, 0, "{name}");
        assert!(out.starts_with("trap -- ''"), "{name}: {out}");
    }
    // The writer gets EPIPE and fails instead of being killed (141).
    let (out, _) = hzksh("trap '' PIPE; yes 2>/dev/null | head -1; echo ${PIPESTATUS[0]}");
    assert_eq!(out, "y\n1\n");
    let status = "grep SigIgn /proc/self/status";
    let pipe = 1 << (13 - 1);
    let xfsz = 1 << (25 - 1);
    assert_eq!(ignored_in_child(status) & pipe, 0);
    assert_ne!(
        ignored_in_child(&format!("trap '' PIPE; {status}")) & pipe,
        0
    );
    assert_ne!(
        ignored_in_child(&format!("trap '' PIPE; ({status})")) & pipe,
        0
    );
    assert_ne!(
        ignored_in_child(&format!("trap '' PIPE; {status} | cat")) & pipe,
        0
    );
    assert_ne!(
        ignored_in_child(&format!("trap '' XFSZ; {status}")) & xfsz,
        0
    );
    assert_eq!(
        ignored_in_child(&format!("trap '' PIPE; trap - PIPE; {status}")) & pipe,
        0
    );
    assert_eq!(
        ignored_in_child(&format!("trap 'echo p' PIPE; {status}")) & pipe,
        0
    );
}

#[test]
fn command_substitution_is_a_subshell() {
    assert_eq!(hzksh("x=$(exit 3); echo $?").0, "3\n");
    assert_eq!(hzksh("x=$(set -e); false; echo on").0, "on\n");
    assert_eq!(
        hzksh("x=$(trap 'echo T' EXIT; echo a); echo \"$x\"").0,
        "a\nT\n"
    );
}

#[test]
fn exec_replaces_the_shell_or_redirects_it() {
    assert_eq!(hzksh("exec echo replaced; echo no").0, "replaced\n");
    assert_eq!(
        hzksh("exec 2>/dev/null; exec hzksh-nope; echo no"),
        (String::new(), 127)
    );
}

#[test]
fn pipefail_with_errexit_stops_the_script() {
    assert_eq!(hzksh("set -eo pipefail; false | true; echo no").1, 1);
}

#[test]
fn wait_returns_the_status_of_background_jobs() {
    let script = "(exit 7) & wait $!; echo $?; false & wait %1; echo $?; \
                  sleep 0.1 & sleep 0.2 & wait; jobs; echo done; wait 99999 2>/dev/null; echo $?";
    assert_eq!(hzksh(script).0, "7\n1\ndone\n127\n");
}

#[test]
fn kill_signals_jobs_and_pids() {
    let script = "sleep 30 & kill %1; wait %1; echo $?; sleep 30 & kill -9 $!; wait $!; echo $?; \
                  kill -s INT %9 2>/dev/null; echo $?";
    assert_eq!(hzksh(script).0, "143\n137\n1\n");
    assert_eq!(
        hzksh("kill -l 9; kill -l 130; kill -BOGUS 1 2>/dev/null; echo $?").0,
        "KILL\nINT\n1\n"
    );
    // Several at once, a name gives its number, and a number past the
    // statuses is not taken as one.
    assert_eq!(
        hzksh("kill -l 2 15 9 INT sigterm; kill -l 999 2>&1; echo $?").0,
        "INT\nTERM\nKILL\n2\n15\nhzksh: kill: 999: invalid signal\n1\n"
    );
}

#[test]
fn disown_forgets_jobs() {
    assert_eq!(
        hzksh("sleep 0.2 & disown; jobs; sleep 0.2 & disown -a; jobs; echo ok").0,
        "ok\n"
    );
}

#[test]
fn umask_shows_and_sets_the_mask() {
    let script = "umask 022; umask; umask -S; umask 077; umask; umask u=rwx,g=rx,o=; umask; \
                  umask g+w; umask -S; umask 9 2>/dev/null; echo $?";
    assert_eq!(
        hzksh(script).0,
        "0022\nu=rwx,g=rx,o=rx\n0077\n0027\nu=rwx,g=rwx,o=\n1\n"
    );
}

#[test]
fn ulimit_shows_and_lowers_limits() {
    let (out, _) = hzksh(
        "ulimit -n 256; ulimit -n; ulimit -Sn; ulimit -a | grep -c '(-n)'; ulimit -z 2>/dev/null; echo $?",
    );
    assert_eq!(out, "256\n256\n1\n1\n");
}

#[test]
fn conditional_expressions() {
    let script = r#"x="a b"; v=v1.22.3
        [[ $x == "a b" && $x == a* ]] && echo pattern
        [[ $x == "a*" ]] || echo quoted
        [[ ! -f /nonexistent || 1 -eq 2 ]] && echo not
        [[ ( 2 -gt 1 ) && b > a && 3+1 -eq 4 ]] && echo numbers
        [[ $v =~ ^v([0-9]+)\.([0-9]+) ]] && echo "$BASH_REMATCH"
        [[ a.b =~ "a.b" && ! axb =~ "a.b" ]] && echo literal
        [[ -v v && ! -v nope ]] && echo set
        case a in a) [[ -n x ]] && echo case;; esac
        echo [[ word ]]"#;
    let expected = "pattern\nquoted\nnot\nnumbers\nv1.22\nliteral\nset\ncase\n[[ word ]]\n";
    assert_eq!(hzksh(script), (expected.into(), 0));
}

#[test]
fn here_documents_and_strings() {
    let script = "name=world\ncat <<EOF\nhi $name $((1+2)) 'q' \\$x\nEOF\n\
                  cat <<'RAW'\n$name\nRAW\n\tcat <<-TAB\n\ttabs $name\n\tTAB\n\
                  cat <<A; cat <<B\none\nA\ntwo\nB\n\
                  tr a-z A-Z <<< \"up $name\"\n\
                  while read -r l; do echo \"[$l]\"; done <<END\nl1\nl2\nEND\n";
    let expected = "hi world 3 'q' $x\n$name\ntabs world\none\ntwo\nUP WORLD\n[l1]\n[l2]\n";
    assert_eq!(hzksh(script), (expected.into(), 0));
    assert_eq!(hzksh("cat <<EOF\nno end").1, 2);
}

#[test]
fn large_here_documents_do_not_block() {
    // Too long for `-c`: the script goes in a file.
    let path = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-heredoc-test-{}", std::process::id())),
    );
    let body = "y".repeat(200_000);
    std::fs::write(&path, format!("cat <<EOF | wc -c\n{body}\nEOF\n")).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc"])
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "200001");
}

#[test]
fn indexed_arrays() {
    let script = r#"a=(um "dois tres" quatro)
        echo ${#a[@]} "${a[1]}" ${a[-1]} $a
        for x in "${a[@]}"; do echo "<$x>"; done
        a+=(cinco); a[7]=sete; i=1; a[i+1]=X
        echo ${!a[@]} "${a[*]}"
        echo ${a[@]:1:2} "${a[@]#d}" ${#a[1]}
        unset 'a[1]'; echo ${!a[@]}
        c=([2]=x [0]=y z); echo ${!c[@]} ${c[@]}
        e=(); echo ${#e[@]} "[${e[@]}]" ${e[@]:-empty}
        n=1; n+=2; declare -i k=1; k+=2; echo $n $k"#;
    let expected = "3 dois tres quatro um\n<um>\n<dois tres>\n<quatro>\n\
                    0 1 2 3 7 um dois tres X cinco sete\n\
                    dois tres X um ois tres X cinco sete 9\n0 2 3 7\n\
                    0 1 2 y z x\n0 [] empty\n12 3\n";
    assert_eq!(hzksh(script), (expected.into(), 0));
}

#[test]
fn associative_arrays_and_declarations() {
    let script = r#"declare -A m; m[ab]=1; k="c d"; m[$k]=2
        echo ${m[$k]} ${#m[@]} ${!m[@]}
        declare -p m
        f() { local -a l=("$@"); echo ${#l[@]} ${l[1]}; }; f a "b c"; echo "[${l[@]}]"
        readonly r=(p q); echo ${r[1]}; (r[0]=z) 2>/dev/null || echo refused"#;
    let expected = "2 2 ab c d\ndeclare -A m=([ab]=\"1\" ['c d']=\"2\")\n2 b c\n[]\nq\nrefused\n";
    assert_eq!(hzksh(script).0, expected);
}

#[test]
fn read_mapfile_and_pipestatus() {
    let script = r#"IFS=: read -ra p <<< "/a:/b c:/d"; echo ${#p[@]} "${p[1]}"
        read -r x y <<< "  um dois  tres  "; echo "[$x][$y]"
        IFS= read -r l <<< "  keep  "; echo "[$l]"
        IFS=, read a b c <<< "1,,3"; echo "[$a][$b][$c]"
        printf 'a\nb c\n' | { mapfile -t lines; echo ${#lines[@]} "${lines[1]}"; }
        true | false | (exit 3); echo ${PIPESTATUS[@]}"#;
    let expected = "3 /b c\n[um][dois  tres]\n[  keep  ]\n[1][][3]\n2 b c\n0 1 3\n";
    assert_eq!(hzksh(script).0, expected);
}

/// A file is read in blocks: the offset left behind is that of a reader
/// that took one byte at a time.
#[test]
fn read_and_mapfile_leave_a_file_after_what_they_took() {
    let dir = std::env::temp_dir().join(format!("hzksh-readblk-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = r#"cd "$1"; printf '1\n2\n3\n4\n' > f
        { read -r a; head -n1; read -r b; echo "$a|$b"; } < f
        exec 3<f; read -u 3 x; read -u 3 y; echo "$x$y"; cat <&3
        { mapfile -t -n 2 m; cat; } < f
        { mapfile -t -s 1 -n 1 m; read -r a; echo "${m[0]} $a"; } < f
        { read -N 3 a; read -n 1 b; echo "[$a][$b]"; cat; } < f
        printf 'a b\0c\0' > z; { read -r -d '' a; mapfile -d '' -t m; } < z; echo "$a,${m[*]}"
        printf 'x\0y\nend' > e; { read -r a; read -r b; echo "$? $a $b"; } < e
        printf '%05000d\\\nTAIL\nnext\n' 0 > l; { read a; read b; } < l; echo ${#a} ${a: -5} $b
        cb() { echo "cb $1 $2"; }; mapfile -t -c 2 -C cb m < f
        read -t 5 a < f; read -r b <<< here; echo "$a $b""#;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", script, "t"])
        .arg(&dir)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let expected = "2\n1|3\n12\n3\n4\n3\n4\n2 3\n[1\n2][]\n3\n4\n\
                    a b,c\n1 xy end\n5004 0TAIL next\ncb 1 2\ncb 3 4\n1 here\n";
    assert_eq!(String::from_utf8_lossy(&output.stdout), expected);
}

#[test]
fn process_substitution() {
    let script = r#"diff <(printf 'a\nb\n') <(printf 'a\nc\n') >/dev/null; echo diff=$?
        cat <(echo um) <(echo dois)
        n=0; while read -r l; do n=$((n+1)); done < <(seq 5); echo n=$n
        echo hi > >(tr a-z A-Z); sleep 0.2
        head -1 <(yes)
        f() { cat "$1"; }; f <(echo func)
        before=$(ls /proc/self/fd | wc -l)
        for i in $(seq 100); do cat <(echo $i) >/dev/null; done
        [ "$(ls /proc/self/fd | wc -l)" = "$before" ] && echo "no leak""#;
    let expected = "diff=1\num\ndois\nn=5\nHI\ny\nfunc\nno leak\n";
    assert_eq!(hzksh(script), (expected.into(), 0));
}

#[test]
fn select_menus() {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", "PS3='> '; select f in a 'b c'; do echo \"[$f][$REPLY]\"; [ \"$f\" = a ] && break; done"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"2\n9\n\n1\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "[b c][2]\n[][9]\n[a][1]\n"
    );
    let menu = "1) a\n2) b c\n> ";
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        format!("{menu}> > {menu}")
    );
}

#[test]
fn case_fall_through_and_regex_groups() {
    let script = r#"for x in a b c z; do
          case $x in a) echo A;& b) echo "B$x";; c) echo C;;& [a-c]) echo abc;; *) echo other;; esac
        done
        [[ v1.22 =~ ^v([0-9]+)\.([0-9]+)(x)? ]] && echo "$BASH_REMATCH|${BASH_REMATCH[1]}|${BASH_REMATCH[2]}|${#BASH_REMATCH[@]}""#;
    let expected = "A\nBa\nBb\nC\nabc\nother\nv1.22|1|22|4\n";
    assert_eq!(hzksh(script), (expected.into(), 0));
}

/// A scratch directory under the target dir, emptied first.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn not_found_suggests_names_from_path_in_scripts() {
    let dir = scratch("not-found-path");
    std::fs::write(dir.join("hzkprobe"), "#!/bin/sh\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", "hzkprobx"])
        .env("PATH", &dir)
        .env("HOME", &dir)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("did you mean hzkprobe?"), "{stderr}");
    assert_eq!(output.status.code(), Some(127));
}

#[test]
fn profile_times_plugins_rc_and_segments() {
    let home = scratch("profile-home");
    std::fs::write(home.join(".hzkshrc"), "x=1\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("profile")
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .current_dir(&home)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{stdout}");
    for expected in [
        "startup",
        "plugins (",
        "~/.hzkshrc",
        "prompt",
        "directory index",
        " ms",
    ] {
        assert!(
            stdout.contains(expected),
            "missing {expected:?} in:\n{stdout}"
        );
    }
    // No color when not on a terminal.
    assert!(!stdout.contains('\x1b'), "{stdout}");
}

#[test]
fn source_passes_its_arguments_and_restores_them() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-source-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("args.sh");
    std::fs::write(&file, "echo \"$# $1 $2\"\n").unwrap();
    let script = format!(
        "set -- outer; . {0} a 'b c'; source {0}; echo $1",
        file.display()
    );
    assert_eq!(hzksh(&script).0, "2 a b c\n1 outer \nouter\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn ansi_c_quotes_decode_escapes() {
    let (out, _) = hzksh(r#"echo $'a\tb' $'\x41\u00e9\101' $'it\'s' "$'x'" $'\q'"#);
    assert_eq!(out, "a\tb AéA it's $'x' \\q\n");
}

#[test]
fn no_variable_holds_a_nul_byte() {
    // With a NUL in an exported variable every program would fail to start.
    let script = r#"export Y="$(printf 'a\0b')"; /bin/echo "$Y"; x=$'c\0d'; echo "${#x}";
                    printf 'e\0f\n' | { read v; echo "$v"; }; printf -v w 'g\0h'; echo "$w";
                    printf 'i\0j\n' | { mapfile -t m; echo "${m[0]}"; }"#;
    assert_eq!(hzksh(script).0, "ab\n1\nef\ng\nij\n");
}

#[test]
fn posix_classes_in_case_conditions_and_trims() {
    let script = "case a1 in [[:alpha:]][[:digit:]]) echo case;; esac; \
                  [[ X == [[:upper:]] ]] && echo cond; v=abc123; echo ${v%%[[:digit:]]*}";
    assert_eq!(hzksh(script).0, "case\ncond\nabc\n");
}

#[test]
fn help_and_unknown_options() {
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .args(args)
            .output()
            .unwrap()
    };
    let help = run(&["--help"]);
    assert!(String::from_utf8_lossy(&help.stdout).starts_with("usage: hzksh"));
    assert_eq!(help.status.code(), Some(0));
    assert_eq!(run(&["--nope"]).status.code(), Some(2));
    let combined = run(&["--norc", "-lc", "echo $0 $1", "name", "one"]);
    assert_eq!(String::from_utf8_lossy(&combined.stdout), "name one\n");
}

/// Runs `source` in a scratch directory, for scripts that write files.
fn in_scratch(source: &str) -> String {
    let dir = hzksh_testdir::TempDir::at(std::env::temp_dir().join(format!(
        "hzksh-fd-{}-{:x}",
        std::process::id(),
        source.len()
    )));
    std::fs::create_dir_all(&dir).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .current_dir(&dir)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

#[test]
fn exec_opens_and_closes_numbered_descriptors() {
    let out = in_scratch("exec 3>f; echo a >&3; sh -c 'echo b >&3'; exec 3>&-; cat f; echo c >&3");
    assert_eq!(out, "a\nb\nhzksh: 3: bad file descriptor\n");
}

#[test]
fn numbered_descriptors_on_commands_blocks_and_reads() {
    let out = in_scratch(
        "{ echo a >&3; echo b >&3; } 3>f; cat f; exec 7<f; read l <&7; echo got $l; \
         cat 5<f <&5 | wc -l; echo xy > g; cat <> g",
    );
    assert_eq!(out, "a\nb\ngot a\n2\nxy\n");
}

#[test]
fn named_descriptors_pipe_both_and_closing_stderr() {
    let out = in_scratch(
        "exec {fd}>f; echo $fd; echo w >&$fd; exec {fd}>&-; cat f; \
         ls /nope |& wc -l; ls /nope 2>&-; echo st=$?",
    );
    assert_eq!(out, "10\nw\n1\nst=2\n");
}

#[test]
fn extended_globs_in_files_case_and_conditions() {
    let out = in_scratch(
        "touch a.rs b.c c.md .h.rs; echo !(*.rs); echo @(a|b).*; \
         case aaab in +(a)b) echo case;; esac; [[ x.rs == *.@(rs|c) ]] && echo cond; \
         v=f.tar.gz; echo ${v%.@(gz|bz2)}",
    );
    assert_eq!(out, "b.c c.md\na.rs b.c\ncase\ncond\nf.tar\n");
}

#[test]
fn shopt_changes_globbing_and_matching() {
    let out = in_scratch(
        "touch A.md .h; shopt -s nullglob; echo [ zz* ]; shopt -s dotglob; echo *; \
         shopt -s nocaseglob; echo a*; shopt -s nocasematch; [[ ABC == abc ]] && echo nc; \
         shopt -q nullglob && echo q; set -f; echo *; shopt -s nope",
    );
    assert_eq!(
        out,
        "[ ]\n.h A.md\nA.md\nnc\nq\n*\nhzksh: shopt: nope: unknown option\n"
    );
}

#[test]
fn arithmetic_bases_and_let() {
    let (out, _) = hzksh(
        "echo $((16#ff)) $((2#1010)) $((017)) $((10#09)) $((0x1F)); \
         let a=5*3 b=a+1; echo $a $b; let 0; echo st=$?",
    );
    assert_eq!(out, "255 10 15 9 31\n15 16\nst=1\n");
}

#[test]
fn printf_builtin_and_v() {
    let (out, _) = hzksh(
        "printf '%s=%03d|%-3s|%.2f\\n' a 7 b 3.14159; printf '%s,' x y z; echo; \
         printf -v v '%05.1f' 2.25; echo \"[$v]\"; printf '%x %o %e\\n' 255 8 1500",
    );
    assert_eq!(out, "a=007|b  |3.14\nx,y,z,\n[002.2]\nff 10 1.500000e+03\n");
}

#[test]
fn declare_case_and_references() {
    let (out, _) = hzksh(
        "declare -l l=ABC; declare -u u=abc; l=XyZ; echo $l $u; \
         declare -n r=target; r=5; echo $target; target=6; echo $r; \
         f(){ local -n out=$1; out=done; }; f result; echo $result; \
         unset r; echo \"[$target]\"; declare -p r",
    );
    assert_eq!(out, "xyz ABC\n5\n6\ndone\n[]\ndeclare -n r=\"target\"\n");
}

#[test]
fn a_builtin_piped_into_a_block_ends() {
    let (out, status) = hzksh(
        "echo a | { cat; }; echo b | (cat); printf 'x\\ny\\n' | { mapfile -t l; echo ${#l[@]}; }",
    );
    assert_eq!((out.as_str(), status), ("a\nb\n2\n", 0));
}

#[test]
fn read_limits_and_timeouts() {
    let (out, _) = hzksh(
        "printf 'abcdef\\n' | { read -n 3 x; read y; echo \"[$x][$y]\"; }; \
         printf 'ab\\ncd\\n' | { read -N 4 x; echo \"[$x]\"; }; \
         sleep 2 | { read -t 0.2 x; echo st=$?; }; printf 'a\\0b\\0' | { mapfile -d '' -t l; echo ${#l[@]}; }",
    );
    assert_eq!(out, "[abc][def]\n[ab\nc]\nst=142\n2\n");
}

#[test]
fn set_tests_wait_any_and_cd_flags() {
    let (out, _) = hzksh(
        "a=(1); [[ -v a[0] ]] && echo e0; [[ -v a[3] ]] || echo no3; x=1; [ -v x ] && echo x; \
         [ ! -v nope ] && echo nope; sleep 0.3 & sleep 0.05 & wait -n; echo $?; wait -n; wait -n; \
         echo $?; cd -L /usr/bin/..; pwd",
    );
    assert_eq!(out, "e0\nno3\nx\nnope\n0\n127\n/usr\n");
}

#[test]
fn introspection_variables_and_builtins() {
    let (out, _) = hzksh(
        "inner() { echo \"${FUNCNAME[@]}\" ${#FUNCNAME[@]}; caller 0 >/dev/null && echo has-caller; }; \
         outer() { inner; }; outer; caller || echo outside; \
         RANDOM=7; a=$RANDOM$RANDOM; RANDOM=7; [ \"$a\" = \"$RANDOM$RANDOM\" ] && echo seeded; \
         [[ $EPOCHREALTIME =~ ^[0-9]+\\.[0-9]{6}$ ]] && echo epoch; times | wc -l; help cd | head -1",
    );
    assert_eq!(
        out,
        "inner outer main 3\nhas-caller\noutside\nseeded\nepoch\n2\ncd [-L|-P] [dir | -]\n"
    );
}

#[test]
fn complete_definitions_list_and_remove() {
    let (out, _) = hzksh(
        "complete -W 'a b' x; complete -d -f y; complete -p; complete -r x; complete; \
         complete -p nope; echo $?",
    );
    assert_eq!(
        out,
        "complete -W 'a b' x\ncomplete -d -f y\ncomplete -d -f y\n1\n"
    );
}

#[test]
fn test_takes_and_or_and_parentheses() {
    let (out, _) = hzksh(
        "[ -n a -a -n b ] && echo and; [ -z a -o -n b ] && echo or; \
         [ \\( -z '' -o x = y \\) -a ! -d /nope ] && echo group; [ a -a '' ] || echo empty; \
         x=1; [ -v x -a 1 -eq 1 ] && echo v; [ / -ef /. ] && echo same; [ \\( a = b ]; echo $?",
    );
    assert_eq!(out, "and\nor\ngroup\nempty\nv\nsame\n2\n");
}

#[test]
fn test_exits_2_on_an_expression_it_cannot_read() {
    let (out, _) = hzksh(
        "[ 1x -eq 1 ] 2>/dev/null; echo $?; [ a -foo b ] 2>/dev/null; echo $?; \
         test -z a b 2>/dev/null; echo $?; [ a 2>/dev/null; echo $?; [ 1 -eq 2 ]; echo $?; \
         [ 1x -eq 1 ] 2>&1 | grep -c 'integer expression expected: 1x'",
    );
    assert_eq!(out, "2\n2\n2\n2\n1\n1\n");
}

#[test]
fn standard_variables_and_the_shell_pid() {
    let (out, _) = hzksh(
        "[ \"$$\" = \"$(echo $$)\" ] && (test \"$$\" != \"$HZKSH_PID\" && echo sub-differs); \
         ( [ \"$$\" = \"$PPID\" ] || echo pid-kept ); \
         [ \"$UID\" = \"$(id -u)\" ] && echo uid; (UID=0) 2>/dev/null || echo readonly; \
         [ -n \"$HOSTNAME\" ] && [ -n \"$MACHTYPE\" ] && echo host; echo \"$-\"",
    );
    assert_eq!(out, "sub-differs\npid-kept\nuid\nreadonly\nhost\nc\n");
}

#[test]
fn a_login_shell_reads_the_profile() {
    let home = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-login-{}", std::process::id())),
    );
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".profile"), "export FROM_PROFILE=yes\n").unwrap();
    let run = |args: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .args(args)
            .env("HOME", &home)
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let show = "echo ${FROM_PROFILE:-no}";
    assert_eq!(run(&["--norc", "-l", "-c", show]), "yes\n");
    assert_eq!(run(&["--norc", "-lc", show]), "yes\n");
    assert_eq!(run(&["--norc", "-l", "--noprofile", "-c", show]), "no\n");
    assert_eq!(run(&["--norc", "-c", show]), "no\n");
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn set_default_registers_the_shell_and_runs_chsh() {
    use std::os::unix::fs::PermissionsExt;
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-setdefault-{}", std::process::id())),
    );
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let log = dir.join("log");
    let fake = |name: &str, body: &str| {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    fake("sudo", "\"$@\"");
    fake(
        "add-shell",
        &format!("echo \"add-shell $*\" >> {}", log.display()),
    );
    fake("chsh", &format!("echo \"chsh $*\" >> {}", log.display()));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .arg("set-default")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .output()
        .unwrap();
    let binary = std::fs::canonicalize(env!("CARGO_BIN_EXE_hzksh")).unwrap();
    let logged = std::fs::read_to_string(&log).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let binary = binary.display();
    assert_eq!(logged, format!("add-shell {binary}\nchsh -s {binary}\n"));
}

#[test]
fn arithmetic_comma_and_the_counting_for_loop() {
    let (out, _) = hzksh(
        "echo $((a=1, b=a+2, a+b)); \
         for ((i=0, j=3; i<3; i++, j--)); do ((i == 1)) && continue; echo $i$j; done; \
         for ((k=0;;k++)); do ((k > 1)) && break; echo k$k; done",
    );
    assert_eq!(out, "4\n03\n21\nk0\nk1\n");
}

#[test]
fn variable_names_and_transformations() {
    let (out, _) = hzksh(
        "zza=1 zzb=2; echo ${!zz*}; for n in \"${!zz@}\"; do printf '[%s]' $n; done; echo; \
         v=\"it's\\\\tx\"; printf '%s\\n' \"${v@Q}\" \"${v@E}\"; \
         w='hello World'; echo \"${w@U}|${w@u}|${w@L}|${w@A}\"; \
         set -- 'a b' c; printf '<%s>' \"${@@Q}\"; echo",
    );
    assert_eq!(
        out,
        "zza zzb\n[zza][zzb]\n'it'\\''s\\tx'\nit's\tx\nHELLO WORLD|Hello World|hello world|w='hello World'\n<'a b'><'c'>\n"
    );
}

#[test]
fn printf_formats_times() {
    let (out, _) = hzksh("TZ=UTC printf '%(%Y-%m-%d %H)T|%(%s)T|[%6(%Y)T]\\n' 86400 0 0");
    assert_eq!(out, "1970-01-02 00|0|[  1970]\n");
}

#[test]
fn time_reports_on_stderr() {
    let (out, _) =
        hzksh("{ time -p true; } 2>&1; TIMEFORMAT='took %0R'; { time sleep 0; } 2>&1; type time");
    assert_eq!(
        out,
        "real 0.00\nuser 0.00\nsys 0.00\ntook 0\ntime is a reserved word\n"
    );
}

#[test]
fn debug_and_return_traps_and_the_sourced_file() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-traps-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let lib = dir.join("lib.sh");
    std::fs::write(&lib, "echo \"in ${HZKSH_SOURCE##*/}\"\n").unwrap();
    let (out, _) = hzksh(&format!(
        "trap 'echo \"> $HZKSH_COMMAND\"' DEBUG; echo one; trap - DEBUG; \
         f() {{ echo body; }}; trap 'echo returned' RETURN; f; . {}; \
         echo \"[${{HZKSH_SOURCE-unset}}]\"",
        lib.display()
    ));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(
        out,
        "> echo one\none\n> trap - DEBUG\nbody\nreturned\nin lib.sh\nreturned\n[unset]\n"
    );
}

#[test]
fn coproc_talks_through_two_pipes() {
    let (out, status) = hzksh(
        "coproc tr a-z A-Z; echo hello >&${COPROC[1]}; eval \"exec ${COPROC[1]}>&-\"; \
         read -r line <&${COPROC[0]}; wait $COPROC_PID; echo \"$line $?\"; \
         coproc UP { read -r l; echo \"<$l>\"; }; echo x >&${UP[1]}; read -r r <&${UP[0]}; echo $r",
    );
    assert_eq!((out.as_str(), status), ("HELLO 0\n<x>\n", 0));
}

#[test]
fn kill_zero_type_paths_command_p_and_builtin() {
    let (out, _) = hzksh(
        "kill -0 $$ && echo alive; kill -0 999999 2>/dev/null || echo gone; \
         type -p echo; echo \"p=$?\"; type -P sh | grep -c /sh; \
         cd() { echo function; }; builtin cd / && pwd; \
         PATH=/nowhere command -p sh -c 'echo standard'; \
         enable -n echo; type -t echo; enable echo; type -t echo; \
         exec -a renamed sh -c 'echo $0'",
    );
    assert_eq!(
        out,
        "alive\ngone\np=0\n1\n/\nstandard\nfile\nbuiltin\nrenamed\n"
    );
}

#[test]
fn read_from_a_descriptor_and_mapfile_ranges() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-mapfile-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("lines");
    std::fs::write(&file, "l1\nl2\nl3\nl4\nl5\n").unwrap();
    let (out, _) = hzksh(&format!(
        "exec 3<{f}; read -u 3 a; read -u 3 b; echo \"$a $b\"; \
         mapfile -t -s 1 -n 2 arr <{f}; echo \"${{arr[@]}}\"; \
         mapfile -t -O 2 arr < <(echo x); echo \"${{arr[@]}}\"; \
         cb() {{ echo \"cb $1 $2\"; }}; mapfile -t -C cb -c 2 m <{f}; \
         exec 4<{f}; mapfile -t -u 4 -n 1 z; echo $z; read -u 9 q 2>/dev/null; echo $?",
        f = file.display()
    ));
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(out, "l1 l2\nl2 l3\nl2 l3 x\ncb 1 l2\ncb 3 l4\nl1\n1\n");
}

#[test]
fn jobs_and_disown_options() {
    let (out, _) = hzksh(
        "sleep 5 & sleep 5 & p=$!; jobs -p | grep -c .; disown -h %2; jobs | grep -c sleep; \
         disown -r; jobs | grep -c sleep; kill $p 2>/dev/null; true",
    );
    assert_eq!(out, "2\n2\n0\n");
}

#[test]
fn hook_functions_run_on_directory_changes() {
    let (out, _) = hzksh(
        "cd /; hzksh_chpwd() { echo \"from $1 to $PWD\"; cd /; }; cd /tmp; pwd; false; cd /usr; echo $?",
    );
    assert_eq!(out, "from / to /tmp\n/\nfrom / to /usr\n0\n");
}

#[test]
fn interactive_command_gets_the_default_node_version() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-nvm-ic-{}", std::process::id())),
    );
    let nvm = dir.join(".nvm");
    std::fs::create_dir_all(nvm.join("alias")).unwrap();
    std::fs::create_dir_all(nvm.join("versions/node/v26.1.0/bin")).unwrap();
    std::fs::write(nvm.join("alias/default"), "v26\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["-i", "-c", "echo $PATH"])
        .env_clear()
        .env("HOME", &dir)
        .env("PATH", "/usr/bin:/bin")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let path = String::from_utf8_lossy(&output.stdout);
    assert!(
        path.starts_with(&format!("{}/versions/node/v26.1.0/bin:", nvm.display())),
        "{path}"
    );
}

#[test]
fn shlvl_counts_nested_shells() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["-c", "echo $SHLVL; \"$HZK\" -c 'echo $SHLVL'"])
        .env("SHLVL", "2")
        .env("HZK", env!("CARGO_BIN_EXE_hzksh"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3\n4\n");
}

#[test]
fn compgen_lists_candidates() {
    let (out, status) = hzksh(
        "f() { :; }; compgen -A function; compgen -W 'start stop status' st; \
         compgen -b ech; compgen -P '<' -S '>' -W 'a'; compgen -k zzz",
    );
    assert_eq!(out, "f\nstart\nstatus\nstop\necho\n<a>\n");
    assert_eq!(status, 1, "no candidate is a failure");
}

#[test]
fn logout_only_ends_a_login_shell() {
    let (out, status) = hzksh("logout 4; echo still here");
    assert_eq!((out.as_str(), status), ("still here\n", 0));
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args([
            "--norc",
            "-l",
            "--noprofile",
            "-c",
            "logout 4; echo not here",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(4));
    assert!(output.stdout.is_empty());
}

#[test]
fn decimal_arithmetic() {
    let (out, _) = hzksh("echo $((1.5 + 1)) $((7 / 2)) $((7 / 2.)); (( 0.5 )) && echo yes");
    assert_eq!(out, "2.5 3 3.5\nyes\n");
}

/// Runs a script file in a fresh `hzksh`; returns stderr and the status.
fn run_file(name: &str, text: &str) -> (String, i32) {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-errfile-{name}-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.sh"), text).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "s.sh"])
        .current_dir(&dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (stderr, output.status.code().unwrap_or(-1))
}

/// stderr of `hzksh -c source`.
fn stderr_of(source: &str) -> (String, i32) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    (stderr, output.status.code().unwrap_or(-1))
}

#[test]
fn script_errors_name_the_file_and_line() {
    let (err, status) = run_file(
        "lines",
        "echo one\n\nnosuchcmd_hz\ncd /nope_hz\nif true; then\n echo x\n",
    );
    assert_eq!(
        err,
        "hzksh: s.sh:3: command not found: nosuchcmd_hz\n\
         hzksh: s.sh:4: cd: /nope_hz: No such file or directory\n\
         hzksh: s.sh:5: missing `fi` to close the `if`, the file ended first\n"
    );
    assert_eq!(status, 2);
    // Outside a script, no place.
    assert_eq!(
        stderr_of("nosuchcmd_hz").0,
        "hzksh: command not found: nosuchcmd_hz\n"
    );
}

#[test]
fn builtins_say_what_is_wrong() {
    let cases = [
        (
            "export 1a=b",
            "hzksh: export: `1a`: not a valid name (letters, digits and _, not starting with a digit)\n",
            1,
        ),
        (
            "unset 1x",
            "hzksh: unset: `1x`: not a valid name (letters, digits and _, not starting with a digit)\n",
            1,
        ),
        ("alias nope_hz", "hzksh: alias: nope_hz: not found\n", 1),
        ("unalias nope_hz", "hzksh: unalias: nope_hz: not found\n", 1),
        (
            "cd a b",
            "hzksh: cd: too many arguments (quote a directory with spaces)\n",
            1,
        ),
        (
            "/etc/passwd",
            "hzksh: /etc/passwd: permission denied (not executable; run it with `sh` or `chmod +x` it)\n",
            126,
        ),
        (
            "./nope_hz.sh",
            "hzksh: ./nope_hz.sh: no such file or directory\n",
            127,
        ),
        (
            "while true; do",
            "hzksh: missing `done` to close the loop\n",
            2,
        ),
        (
            "case x in",
            "hzksh: missing `esac` to close the `case`\n",
            2,
        ),
    ];
    for (source, message, status) in cases {
        assert_eq!(stderr_of(source), (message.to_owned(), status), "{source}");
    }
}

#[test]
fn source_reads_its_own_stdin_and_searches_the_path() {
    assert_eq!(hzksh("echo 'echo in $1' | source /dev/stdin a").0, "in a\n");
    assert_eq!(hzksh("source /dev/stdin <<< 'echo here'").0, "here\n");
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-sp-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("lib.sh"), "echo from-path\n").unwrap();
    let script = format!("cd /; PATH={}:$PATH; source lib.sh", dir.display());
    assert_eq!(hzksh(&script).0, "from-path\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn declare_f_prints_a_definition_that_runs_the_same() {
    let script = "f(){ for i in 1 2; do echo \"<$i>\"; done; }; declare -f f > /dev/null; \
                  eval \"$(declare -f f | sed 's/^f /hz_copy /')\"; hz_copy";
    assert_eq!(hzksh(script).0, "<1>\n<2>\n");
    assert_eq!(hzksh("declare -f nope; echo $?").0, "1\n");
}

#[test]
fn expansions_scripts_expect() {
    assert_eq!(
        hzksh("a=(1 2); printf -v 'a[1]' %s z; echo ${a[@]}").0,
        "1 z\n"
    );
    assert_eq!(hzksh("x=aBc; echo ${x~} ${x~~}").0, "ABc AbC\n");
    assert_eq!(hzksh("USER=me; x='\\u!'; echo ${x@P}").0, "me!\n");
    assert_eq!(hzksh("echo ~root/x").0, "/root/x\n");
    assert_eq!(
        hzksh("echo $HZKSH_SUBSHELL $(echo $HZKSH_SUBSHELL) $( (echo $BASH_SUBSHELL) )").0,
        "0 1 2\n"
    );
}

#[test]
fn wait_p_names_the_job_that_ended() {
    let script = "sleep 0.3 & a=$!; sleep 0.05 & b=$!; wait -n -p v; [ $v = $b ] && echo b; \
                  wait -p w -n; [ $w = $a ] && echo a";
    assert_eq!(hzksh(script).0, "b\na\n");
}

#[test]
fn globs_without_matches_stay_as_written_in_scripts() {
    let empty = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-ng-{}", std::process::id())),
    );
    std::fs::create_dir_all(&empty).unwrap();
    let script = format!(
        "cd {}; for f in *.txt; do echo \"[$f]\"; done; shopt -s nullglob; echo \"<\"*.txt\">\"; \
         shopt -u nullglob; shopt -s failglob; echo *.txt; echo $?",
        empty.display()
    );
    assert_eq!(hzksh(&script).0, "[*.txt]\n\n1\n");
    std::fs::remove_dir_all(&empty).unwrap();
}

#[test]
fn several_lines_of_c_run_like_a_script() {
    let (out, status) = hzksh("alias zz='echo Z'\nf(){ zz; }; f\necho $LINENO; exit 3");
    assert_eq!((out.as_str(), status), ("Z\n3\n", 3));
}

#[test]
fn bash_source_and_lineno_name_the_file_and_the_call() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-bs-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("s.sh");
    std::fs::write(
        &file,
        "f(){ echo ${BASH_SOURCE[0]##*/} ${BASH_LINENO[0]}; }\n\nf\n",
    )
    .unwrap();
    assert_eq!(hzksh(&format!("source {}", file.display())).0, "s.sh 3\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn errors_inside_blocks_and_functions_name_their_own_line() {
    let script = "if true; then\n  echo \"two\nlines\" >/dev/null\n  cd /nope_a\nfi\n\
                  f() {\n  cd /nope_b\n}\nfor i in 1; do cd /nope_c; done\nf\n\
                  eval 'cd /nope_d'\necho $LINENO >&2\n";
    let (err, _) = run_file("blocks", script);
    assert_eq!(
        err,
        "hzksh: s.sh:4: cd: /nope_a: No such file or directory\n\
         hzksh: s.sh:9: cd: /nope_c: No such file or directory\n\
         hzksh: s.sh:7: cd: /nope_b: No such file or directory\n\
         hzksh: s.sh:11: cd: /nope_d: No such file or directory\n\
         12\n"
    );
}

#[test]
fn dots_dash_and_take_change_directory() {
    assert_eq!(hzksh("cd /usr/share/doc; ...; pwd").0, "/usr\n");
    assert_eq!(hzksh("cd /usr; cd /; - >/dev/null; pwd").0, "/usr\n");
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-take-{}", std::process::id())),
    );
    let script = format!("take {}/a/b; pwd", dir.display());
    assert_eq!(hzksh(&script).0, format!("{}/a/b\n", dir.display()));
    std::fs::remove_dir_all(&dir).unwrap();
    let (out, status) = hzksh("shopt -u autocd; cd /; usr 2>/dev/null; echo $?; pwd");
    assert_eq!((out.as_str(), status), ("127\n/\n", 0));
}

#[test]
fn a_trailing_backslash_continues_the_command() {
    assert_eq!(hzksh("echo a \\\nb\necho c\\\nd").0, "a b\ncd\n");
    assert_eq!(hzksh("# note \\\necho shown").0, "shown\n");
    assert_eq!(hzksh("echo last \\").0, "last\n");
}

#[test]
fn quoted_lists_without_items_give_no_argument() {
    let script = "f(){ echo $#; }; set --; f \"$@\"; a=(); f \"${a[@]}\"; f x\"$@\"; f \"\"; \
                  for i in \"$@\"; do echo loop; done";
    assert_eq!(hzksh(script).0, "0\n0\n1\n1\n");
}

#[test]
fn star_joins_with_the_first_ifs_character() {
    let script = "set -- a b; IFS=-; echo \"$*\"; IFS=; echo \"$*\"; unset IFS; echo \"$*\"; \
                  a=(x y); IFS=,; echo \"${a[*]}\"";
    assert_eq!(hzksh(script).0, "a-b\nab\na b\nx,y\n");
}

#[test]
fn a_readonly_assignment_ends_a_script() {
    let (out, status) = hzksh("readonly r=1; (r=2); echo sub; r=2; echo no");
    assert_eq!((out.as_str(), status), ("sub\n", 1));
}

#[test]
fn scripts_do_not_get_plugin_aliases() {
    assert_eq!(
        hzksh("function g { echo G; }; g; type -t ls").0,
        "G\nfile\n"
    );
    assert_eq!(hzksh("alias x='echo X'\nx").0, "X\n");
}

#[test]
fn old_style_arithmetic_expands() {
    assert_eq!(hzksh("a=3; echo $[a+1] \"$[a*2]\" x$[1]y").0, "4 6 x1y\n");
}

#[test]
fn exported_functions_reach_child_shells() {
    let bin = env!("CARGO_BIN_EXE_hzksh");
    let script = format!(
        "f(){{ echo \"F $1\"; }}; export -f f; {bin} --norc -c 'f child'; \
         f(){{ echo new; }}; {bin} --norc -c f; unset -f f; {bin} --norc -c f 2>/dev/null; \
         echo $?; f(){{ :; }}; export -f f; n=$(export); case $n in *BASH_FUNC*) echo listed;; *) echo hidden;; esac; \
         export -f nope 2>/dev/null; echo $?"
    );
    assert_eq!(hzksh(&script).0, "F child\nnew\n127\nhidden\n1\n");
}

#[test]
fn declare_p_double_quotes_values() {
    let script = "y='a \"b\" $c'; declare -p y; a=(1 'x y'); declare -p a; eval \"$(declare -p y)\"; echo \"$y\"";
    assert_eq!(
        hzksh(script).0,
        "declare -- y=\"a \\\"b\\\" \\$c\"\ndeclare -a a=([0]=\"1\" [1]=\"x y\")\na \"b\" $c\n"
    );
}

#[test]
fn scripts_load_plugin_commands_when_first_needed() {
    assert_eq!(
        hzksh("type -t extract; command -v extract").0,
        "builtin\nextract\n"
    );
    let (out, _) = hzksh("ls / >/dev/null; extract 2>&1 | head -1");
    assert!(out.starts_with("usage: extract"), "{out}");
    assert_eq!(hzksh("nosuch_cmd 2>/dev/null; echo $?").0, "127\n");
}

#[test]
fn plain_arithmetic_and_debug_traps_still_work() {
    assert_eq!(
        hzksh("i=0; while ((i<5)); do ((i++)); done; echo $i $((i*2))").0,
        "5 10\n"
    );
    let script =
        "x=4; echo $(( x + $x )) $(( \"3\" + 1 )); trap 'echo \"<$HZKSH_COMMAND>\"' DEBUG; echo a";
    assert_eq!(hzksh(script).0, "8 4\n<echo a>\na\n");
}

#[test]
fn glob_filters_pick_kind_size_age_and_order() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-glob-filters-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
    std::fs::write(dir.join("small"), "a").unwrap();
    std::fs::write(dir.join("big"), "a".repeat(3000)).unwrap();
    std::fs::write(dir.join("sub/deep/x.log"), "").unwrap();
    let script = format!(
        "cd {}; echo *(.); echo *(/); echo *(.Lk+2); echo *(.oL); echo *(.OL[1]); \
         echo **/*.log(.); echo none: *.zzz(N); echo *(.mh-1); f() {{ echo fn; }}; f",
        dir.display()
    );
    let (out, _) = hzksh(&script);
    assert_eq!(
        out,
        "big small\nsub\nbig\nsmall big\nbig\nsub/deep/x.log\nnone:\nbig small\nfn\n"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn decimals_show_fifteen_digits() {
    assert_eq!(
        hzksh("echo $(( 0.1 + 0.2 )) $(( 7 / 2.0 )) $(( 1.5 * 2 ))").0,
        "0.3 3.5 3.0\n"
    );
}

#[test]
fn scripts_cannot_cd_into_a_file() {
    let (out, status) = hzksh("cd /etc/hostname 2>/dev/null; echo $?; pwd");
    let cwd = std::env::current_dir().unwrap();
    assert_eq!((out, status), (format!("1\n{}\n", cwd.display()), 0));
}

/// Like [`hzksh`], stdout as raw bytes.
fn hzksh_bytes(source: &str, env: &[(&str, &[u8])]) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"));
    command.args(["--norc", "-c", source]);
    for (name, value) in env {
        command.env(name, std::ffi::OsStr::from_bytes(value));
    }
    command.output().unwrap().stdout
}

#[test]
fn bytes_that_are_not_utf8_pass_through_unchanged() {
    let all = (0x80..=0xff_u8).collect::<Vec<u8>>();
    let printf: String = all.iter().map(|b| format!("\\x{b:02x}")).collect();
    let out = hzksh_bytes(&format!("x=$(printf '{printf}'); printf %s \"$x\""), &[]);
    assert_eq!(out, all);
    assert_eq!(
        hzksh_bytes("x=$(printf 'a\\xffb'); echo ${#x}", &[]),
        b"3\n"
    );
    assert_eq!(hzksh_bytes("printf %s $'\\xe9\\351'", &[]), b"\xe9\xe9");
    assert_eq!(hzksh_bytes("printf %s $'\\u00e9'", &[]), "é".as_bytes());
    let env = hzksh_bytes(
        "printf %s \"$V\"; sh -c 'printf %s \"$V\"'",
        &[("V", b"\xfe")],
    );
    assert_eq!(env, b"\xfe\xfe");
    assert_eq!(
        hzksh_bytes(
            "read l <<< $'a\\xe9'; printf %s \"$l\"; printf %q \"$l\"",
            &[]
        ),
        b"a\xe9$'a\\351'"
    );
}

#[test]
fn file_names_that_are_not_utf8_are_found_again() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-raw-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let source = format!(
        "cd {}; touch $'\\xff'; for f in *; do [ -e \"$f\" ] && [[ -f $f ]] && echo found; done; \
         echo data > $'\\xff'; cat < $'\\xff'; rm -- $'\\xff'; ls | wc -l",
        dir.display()
    );
    assert_eq!(hzksh_bytes(&source, &[]), b"found\ndata\n0\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn script_bugs_found_against_bash_round_two() {
    let traced = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", "set -x; echo t 2>/dev/null"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&traced.stderr), "+ echo t\n");
    assert_eq!(
        hzksh("a=(b a c); IFS=$'\\n' s=($(sort <<<\"${a[*]}\")); echo ${s[*]}").0,
        "a b c\n"
    );
    assert_eq!(
        hzksh("x=1 y=$x; a=1; a+=2 b=$a; echo $y $a $b").0,
        "1 12 12\n"
    );
    assert_eq!(hzksh("declare -i n=5; n=n+1; echo $n").0, "6\n");
    assert_eq!(hzksh("set -- a b; echo ${!#}").0, "b\n");
    assert_eq!(hzksh("echo (").1, 2);
    assert_eq!(hzksh("return; echo $?").0, "2\n");
    assert_eq!(hzksh("f(){ return 3; }; f; echo $?").0, "3\n");
}

#[test]
fn a_script_stops_at_a_syntax_error_with_status_2() {
    let file = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-syntax-{}.sh", std::process::id())),
    );
    std::fs::write(&file, "echo a\necho )\necho b\n").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc"])
        .arg(&file)
        .output()
        .unwrap();
    std::fs::remove_file(&file).unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "a\n");
    assert_eq!(output.status.code(), Some(2));
}

/// A folder typed as a command enters it only at the prompt; a script gets
/// bash's 126, unless it turns `autocd` on itself.
#[test]
fn a_folder_as_a_command_is_an_error_in_scripts() {
    assert_eq!(hzksh("/; echo $?; pwd").0.lines().next(), Some("126"));
    assert_eq!(hzksh("cd /tmp; shopt -s autocd; /; pwd").0, "/\n");
}

/// `%q` writes what bash writes, so script output can be compared.
#[test]
fn printf_q_quotes_like_bash() {
    let source = r#"printf '%q\n' 'a b$c' '' "it's" "$(printf 'tab\tx')" '~/x' '#c' 'é'"#;
    assert_eq!(
        hzksh(source).0,
        "a\\ b\\$c\n''\nit\\'s\n$'tab\\tx'\n\\~/x\n\\#c\né\n"
    );
}

#[test]
fn the_version_variable_is_the_binary_version() {
    assert_eq!(
        hzksh("echo $HZKSH_VERSION").0,
        format!("{}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn exec_in_a_substitution_does_not_replace_the_shell() {
    assert_eq!(hzksh(r#"x=$(exec echo hi); echo "got $x""#).0, "got hi\n");
    let status = "x=$(exec sh -c 'exit 5'; echo no); echo \"$? [$x]\"";
    assert_eq!(hzksh(status).0, "5 []\n");
    assert_eq!(
        hzksh("x=$(exec hzksh-nope 2>/dev/null); echo $?").0,
        "127\n"
    );
    let trapped = "x=$(trap 'echo T' EXIT; exec echo hi); echo \"$x\"";
    assert_eq!(hzksh(trapped).0, "hi\n");
    // Its redirections stay inside.
    let fds = "x=$(exec 2>&1; ls /hzksh-nope); test -n \"$x\" && echo caught; \
               y=$(exec >/dev/null); echo out; \
               z=$(exec 3>&1); { echo no >&3; } 2>/dev/null; echo $?";
    assert_eq!(hzksh(fds).0, "caught\nout\n1\n");
}

#[test]
fn command_substitution_keeps_its_state_to_itself() {
    assert_eq!(hzksh("set -- a b; y=$(shift); echo $1").0, "a\n");
    assert_eq!(
        hzksh("x=$(f(){ echo leaked; }); f 2>/dev/null; echo $?").0,
        "127\n"
    );
    let aliases =
        "alias k=true; x=$(unalias k; alias q=true); alias k; alias q 2>/dev/null; echo $?";
    assert_eq!(hzksh(aliases).0, "alias k='true'\n1\n");
    assert_eq!(hzksh("umask 022; x=$(umask 077); umask").0, "0022\n");
    assert_eq!(hzksh("x=$(pushd /); dirs -p | wc -l").0.trim(), "1");
}

#[test]
fn a_substitution_ends_at_its_own_parenthesis() {
    let case = "x=$(case a in a) echo yes;; esac); echo $x";
    assert_eq!(hzksh(case), ("yes\n".into(), 0));
    let nested = "x=$(case b in (a) echo 1;; @(b|c)) case c in c) echo 2;; esac;; esac); echo $x";
    assert_eq!(hzksh(nested), ("2\n".into(), 0));
    let comment = "x=$(echo hi # don't )\n); echo $x; y=$(echo case in esac ${#x} a#b); echo $y";
    assert_eq!(hzksh(comment).0, "hi\ncase in esac 2 a#b\n");
}

#[test]
fn xor_assigns() {
    assert_eq!(hzksh("a=5; (( a ^= 1 )); echo $a").0, "4\n");
}

#[test]
fn anchored_empty_patterns_insert() {
    let source = r#"a=(x y); echo "${a[@]/#/-I}"; v=abc; echo ${v/%/!} ${v/#/<}; e=; echo "${e/#/x}${e/%/y}" "${v/z/q}${v//}""#;
    assert_eq!(hzksh(source).0, "-Ix -Iy\nabc! <abc\nxy abcabc\n");
}

#[test]
fn a_word_after_the_duplicate_redirect_takes_both_streams() {
    let file = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-both-{}", std::process::id())),
    );
    let source = format!(
        "{{ echo out; echo err >&2; }} >& '{0}'; cat '{0}'; echo x 2>& nope 2>/dev/null; echo $?",
        file.display()
    );
    assert_eq!(hzksh(&source).0, "out\nerr\n1\n");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn huge_numbers_and_offsets_do_not_overflow() {
    let max = i64::MAX;
    let slice = format!(
        "x=hello; echo ${{x:1:{max}}}; echo [${{x: -10}}]; a=(1 2 3); echo [${{a[@]: -9:2}}]"
    );
    assert_eq!(hzksh(&slice).0, "ello\n[]\n[]\n");
    let index = format!("a[{max}]=z; echo [${{a[-1]}}]");
    assert_eq!(hzksh(&index).1, 0);
    let range = format!("echo {{{}..{max}}}", i64::MIN);
    assert_eq!(hzksh(&range).0, format!("{{{}..{max}}}\n", i64::MIN));
}

#[test]
fn ifs_spaces_belong_to_the_delimiter_next_to_them() {
    let source = r#"set -o posix; IFS=" :"; v="a :b : c::d"; for f in $v; do echo -n "[$f]"; done"#;
    assert_eq!(hzksh(source).0, "[a][b][c][][d]");
}

/// The states of the shell's children after a run: none may be a zombie.
#[test]
fn disowned_jobs_are_reaped() {
    let (out, status) = hzksh(
        "for i in 1 2 3; do sleep 0.1 & disown; done; sleep 0.6; \
         ps -o stat=,comm= --ppid $$",
    );
    assert_eq!(status, 0, "{out}");
    assert!(
        !out.lines().any(|line| line.trim_start().starts_with('Z')),
        "{out}"
    );
}

/// Scripts written for bash that used to panic, fail to parse or do
/// something else.
#[test]
fn bash_scripts_behave_the_same() {
    let cases: &[(&str, &str, i32)] = &[
        ("caller 18446744073709551615", "", 1),
        ("x=$(cat <<EOF\nit's (\nEOF\n)\necho \"$x\"", "it's (\n", 0),
        (
            "x=$(cat <<-'END'\n\tdon't\n\tEND\n); echo \"$x\"",
            "don't\n",
            0,
        ),
        ("echo $(echo $((1<<2))\ncat <<<hi)", "4 hi\n", 0),
        ("readonly R=1; f(){ declare R=2; echo $R; }; f", "1\n", 0),
        ("readonly R=1; f(){ local -i R=5; }; f", "", 1),
        ("readonly R=1; declare -i R", "", 1),
        ("readonly R=1; declare -a R", "", 1),
        (
            "readonly R=1; declare -x R; declare -r R; echo $R",
            "1\n",
            0,
        ),
        ("readonly a=(1); declare a=(2); echo ${a[0]}", "1\n", 0),
        (
            "export p=a; export p+=b; declare x=a; declare x+=b; f(){ local y=a; local y+=b; echo $y; }; f; readonly x+=c; echo $p $x",
            "ab\nab abc\n",
            0,
        ),
        (
            "git-root() { echo hi; }; git-root; a.b(){ echo ab; }; a.b; x:y(){ echo xy; }; x:y",
            "hi\nab\nxy\n",
            0,
        ),
        ("git-root() { :; }; unset git-root; type -t git-root", "", 1),
        ("time ( echo a ); time [[ -e / ]]; echo b", "a\nb\n", 0),
        (
            "printf 'a\\0b\\0' | { readarray -td '' v; echo ${v[@]}; }",
            "a b\n",
            0,
        ),
        (
            "printf '1\\n2\\n3\\n' | { mapfile -tn2 v; echo ${v[@]}; }",
            "1 2\n",
            0,
        ),
        (
            "printf 'a\\nb' | { mapfile v; printf '[%s]' \"${v[@]}\"; }",
            "[a\n][b]",
            0,
        ),
        ("readonly v; echo x | mapfile v", "", 1),
        (
            "HZ=ok; echo `echo \\$HZ` \"`echo \\\"\\$HZ\\\"`\"",
            "ok ok\n",
            0,
        ),
        ("f(){ :; }; unset f; type -t f", "", 1),
        ("g(){ :; }; g=1; unset g; type -t g", "function\n", 0),
        (
            "alias q=\"echo 'x'\"; alias -p; alias =x",
            "alias q='echo '\\''x'\\'''\n",
            1,
        ),
        (
            "complete -o default -o nospace -F _k k && complete -C p y && complete -A file x",
            "",
            0,
        ),
        (
            "[[ -o errexit ]] || echo off; set -e; [[ -o errexit && -a / && -O . ]] && echo on",
            "off\non\n",
            0,
        ),
        ("type nosuch_hz", "", 1),
        ("command -- echo a; command -p -- echo b", "a\nb\n", 0),
    ];
    for (source, stdout, status) in cases {
        assert_eq!(hzksh(source), ((*stdout).to_owned(), *status), "{source}");
    }
}

#[test]
fn path_order_is_the_one_of_bash() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-path-order-{}", std::process::id())),
    );
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    std::fs::write(dir.join("s.sh"), "echo from-cwd\n").unwrap();
    std::fs::write(dir.join("bin/s.sh"), "echo from-path\n").unwrap();
    let program = dir.join("cwdprog_hz");
    std::fs::write(&program, "#!/bin/sh\necho cwdprog\n").unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let source = format!(
        "cd {}; PATH=$PWD/bin:$PATH; source s.sh; PATH=:/bin; cwdprog_hz",
        dir.display()
    );
    let result = hzksh(&source);
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(result, ("from-path\ncwdprog\n".to_owned(), 0));
}

#[test]
fn bashpid_srandom_and_hosttype() {
    let (out, _) = hzksh("echo $$ $BASHPID; (echo $$ $BASHPID)");
    let pids: Vec<&str> = out.split_whitespace().collect();
    assert_eq!(pids[0], pids[1]);
    assert_eq!(pids[2], pids[0]);
    assert_ne!(pids[3], pids[2]);
    let (out, _) = hzksh("echo $SRANDOM $SRANDOM $SRANDOM");
    let numbers: Vec<u32> = out.split_whitespace().map(|n| n.parse().unwrap()).collect();
    assert_eq!(numbers.len(), 3);
    assert!(numbers[0] != numbers[1] || numbers[1] != numbers[2]);
    assert_eq!(
        hzksh("echo $HOSTTYPE").0,
        format!("{}\n", std::env::consts::ARCH)
    );
}

#[test]
fn z_goes_back_below_and_to_paths() {
    let home = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-zjump-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&home);
    for dir in ["work/sub/app", "other/app"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    let home = home.canonicalize().unwrap();
    // A script loads the plugins, and so records visits, from its first `z`.
    let source = "z -l; cd ~/work/sub/app; cd ~/other/app; cd ~/other/app/..; \
                  z - ; pwd; cd ~/work; z -c app; pwd; z -c other || echo none; \
                  cd ~; z other/app; pwd";
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .env("HOME", &home)
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .current_dir(&home)
        .output()
        .unwrap();
    let at = |dir: &str| home.join(dir).display().to_string();
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!(
            "{}\n{}\nnone\n{}\n",
            at("other/app"),
            at("work/sub/app"),
            at("other/app")
        ),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn profile_files_of_a_non_utf8_home_run_except_in_safe_mode() {
    use std::os::unix::ffi::OsStrExt;
    let mut name = format!("hzksh-profile-{}-", std::process::id()).into_bytes();
    name.push(0xff);
    let home =
        hzksh_testdir::TempDir::at(std::env::temp_dir().join(std::ffi::OsStr::from_bytes(&name)));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".profile"), "FROM_PROFILE=yes\n").unwrap();
    let run = |flags: &[&str]| {
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
            .args(flags)
            .args(["-l", "-c", "echo \"[$FROM_PROFILE]\""])
            .env("HOME", &home)
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("HZKSH_CONFIG_HOME")
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(run(&[]).ends_with("[yes]\n"));
    assert!(run(&["--safe"]).ends_with("[]\n"));
    std::fs::remove_dir_all(home).unwrap();
}

/// Runs `source` like [`hzksh`], but kills the shell and fails after 30
/// seconds: a pipeline that blocks must not hang the test run.
fn hzksh_within_time(source: &str) -> String {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"))
        .args(["--norc", "-c", source])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        std::io::Read::read_to_string(&mut stdout, &mut text).unwrap();
        text
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("hzksh did not finish: {source}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    reader.join().unwrap()
}

#[test]
fn builtins_pass_more_than_a_pipe_holds_to_each_other() {
    // 2 MiB (262144 lines) from one builtin to the next, also through a
    // program and through a function in the middle.
    let lines = "s=$'abcdefg\\n'; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18; \\
                 do s=$s$s; done; printf %s \"$s\"";
    let direct = format!("{lines} | mapfile -t a; echo ${{#a[@]}} ${{a[-1]}}");
    assert_eq!(hzksh_within_time(&direct), "262144 abcdefg\n");
    let program = format!("{lines} | cat | mapfile -t a; echo ${{#a[@]}}");
    assert_eq!(hzksh_within_time(&program), "262144\n");
    let function = format!(
        "f(){{ mapfile -t b; printf '%s\\n' \"${{b[@]}}\"; }}; {lines} | f | mapfile -t a; echo ${{#a[@]}}"
    );
    assert_eq!(hzksh_within_time(&function), "262144\n");
    // The last builtin still runs in the shell; `$PIPESTATUS` sees them all.
    let status = "true | false | read x; echo ${PIPESTATUS[@]}";
    assert_eq!(hzksh_within_time(status), "0 1 1\n");
}

/// Highlighting is for terminals: what a pipe or a file gets is unchanged.
#[test]
fn printed_definitions_stay_plain_off_a_terminal() {
    let script = "f(){ ls -l \"$HOME\"; }; alias q='ls -l'; type f; declare -f f; alias q; alias";
    let body = "f () {\n    ls -l \"${HOME}\"\n}\n";
    let line = "alias q='ls -l'\n";
    let (out, ..) = hzksh(script);
    assert!(
        out.starts_with(&format!("f is a shell function\n{body}{body}{line}")),
        "{out:?}"
    );
    assert!(out.contains(line) && !out.contains('\x1b'), "{out:?}");
}

#[test]
fn redirected_builtins_read_and_write_what_they_were_given() {
    let file = std::env::temp_dir().join(format!("hzksh-fd-views-{}", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let source = format!(
        "printf '1\\n2\\n' > {f}; while read -r l; do echo \"$l\"; done < {f}; \
         while read -r l; do echo \"$l\"; done < {f} | cat; \
         {{ exec echo block; }} > {f}; echo no",
        f = file.display()
    );
    assert_eq!(hzksh(&source), ("1\n2\n1\n2\n".to_owned(), 0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "block\n");
    std::fs::remove_file(file).unwrap();
}

#[test]
fn builtin_write_errors_still_fail_the_command() {
    assert_eq!(
        hzksh("echo a 2>/dev/null >/dev/full; echo $?; printf a 2>/dev/null >/dev/full; echo $?").0,
        "1\n1\n"
    );
    // A reader that leaves early ends the writing side quietly.
    assert_eq!(
        hzksh("for ((i=0;i<20000;i++)); do echo $i; done 2>/dev/null | head -n 1").0,
        "0\n"
    );
}

#[test]
fn lengths_of_arrays_and_arguments() {
    let source = "a=(1 2 3); declare -a e; declare -A m=([x]=1 [y]=2); v=s; declare -n r=a; set -- p q; \
                  echo ${#a[@]} ${#a[*]} ${#e[@]} ${#u[@]} ${#m[@]} ${#v[@]} ${#r[@]} ${#@} ${#*}; \
                  b=(1 2); b[10]=x; unset 'b[0]'; echo ${#b[@]} \"${#b[*]}\"; \
                  f() { echo ${#FUNCNAME[@]} ${#@}; }; f; set --; echo ${#@} ${#*}";
    assert_eq!(
        hzksh(source),
        ("3 3 0 0 2 1 3 2 2\n2 2\n2 0\n0 0\n".to_owned(), 0)
    );
    // An unset or empty array has length 0 under `set -u` too.
    assert_eq!(
        hzksh("set -u; e=(); echo ${#u[@]} ${#e[@]} ${#@}"),
        ("0 0 0\n".to_owned(), 0)
    );
}

#[test]
fn appending_to_a_variable() {
    let source = "s=ab; s+=cd; declare -l l=A; l+=B; a=(x y); a+=z; declare -i n=1; n+=2; \
                  echo $s $l ${a[*]} $n; \
                  s=ab; f() { local s=q; s+=w; echo $s; }; f; echo $s; \
                  export e=1; e+=2; env | grep '^e='; \
                  t=a; declare -n ref=t; ref+=b; echo $t; unset u; u+=x; echo $u; \
                  SECONDS+=1; PWD+=x; RANDOM+=1; (s+=sub; echo $s); echo $s";
    assert_eq!(
        hzksh(source),
        (
            "abcd ab xz y 3\nqw\nab\ne=12\nab\nx\nabsub\nab\n".to_owned(),
            0
        )
    );
    assert_eq!(hzksh("readonly r=1; r+=x; echo after"), (String::new(), 1));
}

#[test]
fn arithmetic_errors_stop_a_script() {
    // Each case is a line of its own, as in a script file: without posix
    // mode the script goes on at the next line, as bash goes on there.
    let run = |posix: bool, line: &str| {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_hzksh"));
        command.arg("--norc");
        if posix {
            command.arg("--posix");
        }
        let output = command
            .args(["-c", &format!("{line}\necho after")])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        (stdout, output.status.code().unwrap_or(-1))
    };
    // In posix mode an error in a word, an assignment value or a file name
    // stops the script.
    let stops = [
        "echo $((1/0))",
        "x=$((1/0))",
        "echo $(( 1 + ))",
        "f() { echo $((1/0)); echo in; }; f",
        "export x=$((1/0))",
        "x=$((1/0)) true",
        "echo hi > $((1/0))",
        "{ echo $((1/0)); }",
        "if echo $((1/0)); then :; fi",
        "echo $((1/0)) || echo or",
    ];
    for line in stops {
        assert_eq!(run(true, line), (String::new(), 1), "{line}");
        assert!(run(false, line).0.ends_with("after\n"), "{line}");
    }
    assert_eq!(
        run(true, "trap 'echo exit' EXIT; echo $((1/0))"),
        ("exit\n".to_owned(), 1)
    );
    // Only the command fails here, also in posix mode.
    for line in [
        "declare -i n; n=1/0",
        "declare -i n=1; n+=1/0",
        "a[1/0]=1",
        "a=([1/0]=1)",
        "cat <<<$((1/0))",
        "cat <<E\n$((1/0))\nE",
        "((1/0))",
        "let 1/0",
        "( echo $((1/0)) )",
        "x=$(echo $((1/0)))",
        "echo a | echo $((1/0))",
        "echo $((1/0)) | cat",
        "for ((i=1/0;;)); do :; done",
    ] {
        assert_eq!(run(true, line).0, "after\n", "{line}");
        assert_eq!(run(false, line).0, "after\n", "{line}");
    }
}
