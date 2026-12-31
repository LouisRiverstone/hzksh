use std::io::{BufRead, BufReader, Read, Write};

use super::*;
use crate::shell::Vars;

fn upper(_: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut input = String::new();
    io.stdin
        .read_to_string(&mut input)
        .map_err(|e| ShellError::new("IO", e.to_string()))?;
    io.stdout
        .write_all(input.to_uppercase().as_bytes())
        .map_err(|e| ShellError::new("IO", e.to_string()))?;
    Ok(0)
}

fn count_lines(_: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let lines = BufReader::new(&mut io.stdin).lines().count();
    writeln!(io.stdout, "{lines}").map_err(|e| ShellError::new("IO", e.to_string()))?;
    Ok(0)
}

fn fail(_: &mut Shell, _: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    Err(ShellError::new("BOOM", "builtin failed"))
}

fn shell() -> Shell {
    let mut shell = Shell::new(Vars::from_env(), std::env::temp_dir());
    shell.builtins.insert("upper", upper);
    shell.builtins.insert("count", count_lines);
    shell.builtins.insert("fail", fail);
    shell
}

fn out(shell: &mut Shell, source: &str) -> String {
    capture(shell, source).unwrap()
}

fn temp_dir(name: &str) -> hzksh_testdir::TempDir {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-exec-{name}-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn pipelines_connect_stdout_to_stdin() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "echo hello | tr a-z A-Z | cat"), "HELLO\n");
}

#[test]
fn and_or_short_circuit() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "false && echo no || echo yes"), "yes\n");
    assert_eq!(out(&mut shell, "true || echo no; echo end"), "end\n");
}

#[test]
fn exit_status_and_negation() {
    let mut shell = shell();
    assert_eq!(run_line(&mut shell, "false"), 1);
    assert_eq!(run_line(&mut shell, "! false"), 0);
    assert_eq!(run_line(&mut shell, "sh -c 'exit 7'"), 7);
    assert_eq!(out(&mut shell, "sh -c 'exit 3'; echo $?"), "3\n");
    assert_eq!(run_line(&mut shell, "true | false"), 1);
}

#[test]
fn missing_command_is_127_and_respects_stderr_redirect() {
    let mut shell = shell();
    let status = run_line(&mut shell, "definitely-not-a-command-zz 2>/dev/null");
    assert_eq!(status, 127);
}

#[test]
fn file_redirections() {
    let dir = temp_dir("redir");
    let mut shell = shell();
    let file = dir.join("f").to_string_lossy().into_owned();
    run_line(
        &mut shell,
        &format!("echo one > {file}; echo two >> {file}"),
    );
    assert_eq!(out(&mut shell, &format!("cat < {file}")), "one\ntwo\n");
    run_line(&mut shell, &format!("sh -c 'echo o; echo e >&2' &> {file}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "o\ne\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stderr_duplicated_into_pipe() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "sh -c 'echo err >&2' 2>&1 | cat"), "err\n");
}

#[test]
fn assignments() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "FOO=bar sh -c 'echo $FOO'"), "bar\n");
    assert!(shell.vars.get("FOO").is_none());
    assert_eq!(
        out(&mut shell, "X=5; echo $X; sh -c 'echo [$X]'"),
        "5\n[]\n"
    );
}

#[test]
fn command_substitution_does_not_leak_state() {
    let mut shell = shell();
    let before = shell.cwd.clone();
    assert_eq!(out(&mut shell, "echo $(Y=1; echo $Y)"), "1\n");
    assert!(shell.vars.get("Y").is_none());
    assert_eq!(shell.cwd, before);
}

#[test]
fn builtins_inside_pipelines() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "printf 'a\\nb\\n' | upper | cat"), "A\nB\n");
    assert_eq!(out(&mut shell, "echo hi | upper"), "HI\n");
}

#[test]
fn large_output_into_builtin_does_not_deadlock() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "seq 1 200000 | count"), "200000\n");
}

#[test]
fn builtin_error_sets_failure_status() {
    let mut shell = shell();
    assert_eq!(run_line(&mut shell, "fail 2>/dev/null"), 1);
}

#[test]
fn aliases_apply() {
    let mut shell = shell();
    shell.aliases.insert("say".into(), "echo said".into());
    assert_eq!(out(&mut shell, "say it"), "said it\n");
}

#[test]
fn parse_errors_fail_without_running() {
    let mut shell = shell();
    assert_eq!(run_line(&mut shell, "echo a && ; echo b"), STATUS_SYNTAX);
}

fn wait_for_jobs(shell: &mut Shell) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !shell.jobs.jobs.iter().all(|job| job.is_done()) {
        assert!(
            std::time::Instant::now() < deadline,
            "background job never finished"
        );
        shell.jobs.poll();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn background_jobs_do_not_block() {
    let mut shell = shell();
    let started = std::time::Instant::now();
    assert_eq!(run_line(&mut shell, "sleep 0.3 &"), 0);
    assert!(started.elapsed() < std::time::Duration::from_millis(250));
    assert_eq!(shell.jobs.jobs.len(), 1);
    assert_eq!(shell.var("!"), Some(shell.jobs.jobs[0].pgid.to_string()));
    wait_for_jobs(&mut shell);
    let finished = shell.jobs.take_finished();
    assert_eq!(finished.len(), 1);
    assert!(
        finished[0].starts_with("[1]  done  sleep 0.3  "),
        "{finished:?}"
    );
    assert!(finished[0].ends_with("exit 0 after 0s"), "{finished:?}");
}

#[test]
fn background_runs_builtins_and_chains() {
    let dir = temp_dir("bg");
    let file = dir.join("out").to_string_lossy().into_owned();
    let mut shell = shell();
    run_line(
        &mut shell,
        &format!("X=ok && echo hi | upper > {file} || echo no &"),
    );
    wait_for_jobs(&mut shell);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "HI\n");
    assert_eq!(shell.jobs.jobs[0].status(), 0);
    assert!(shell.vars.get("X").is_none(), "background runs in a copy");
    std::fs::remove_dir_all(dir).unwrap();
}

fn language_shell() -> Shell {
    let mut shell = shell();
    crate::builtins::install(&mut shell);
    shell
}

#[test]
fn conditionals_and_loops() {
    let mut shell = language_shell();
    let source = "for i in 1 2 3 4 5 6; do
        if (( i == 2 )); then continue
        elif [ $i -eq 5 ]; then break
        else echo $i; fi
    done";
    assert_eq!(out(&mut shell, source), "1\n3\n4\n");
    assert_eq!(
        out(
            &mut shell,
            "n=0; while (( n < 3 )); do n=$((n + 1)); done; echo $n"
        ),
        "3\n"
    );
    assert_eq!(
        out(&mut shell, "until true; do echo no; done; echo $?"),
        "0\n"
    );
    let nested =
        "for a in x y; do for b in 1 2; do [ $b = 2 ] && continue 2; echo $a$b; done; done";
    assert_eq!(out(&mut shell, nested), "x1\ny1\n");
    assert_eq!(
        out(
            &mut shell,
            "for a in 1; do for b in 1; do break 2; done; echo no; done; echo ok"
        ),
        "ok\n"
    );
    assert_eq!(out(&mut shell, "if false; then echo a; fi; echo $?"), "0\n");
}

#[test]
fn case_matches_first_arm() {
    let mut shell = language_shell();
    let source = "for f in a.rs b.toml c.go '*'; do
        case $f in
            *.rs|*.toml) echo rust;;
            '*') echo star;;
            *) echo other;;
        esac
    done";
    assert_eq!(out(&mut shell, source), "rust\nrust\nother\nstar\n");
}

#[test]
fn functions_arguments_locals_and_return() {
    let mut shell = language_shell();
    run_line(
        &mut shell,
        "greet() { local name=${1:-world}; echo \"hi $name $#\"; }; x=outer",
    );
    assert_eq!(
        out(&mut shell, "greet; greet ana bia"),
        "hi world 0\nhi ana 2\n"
    );
    assert_eq!(shell.var("name"), None);

    run_line(&mut shell, "f() { local x=inner; g; }; g() { echo $x; }");
    assert_eq!(out(&mut shell, "f; echo $x"), "inner\nouter\n");

    run_line(&mut shell, "r() { return 3; echo unreachable; }");
    assert_eq!(out(&mut shell, "r; echo $?"), "3\n");

    run_line(
        &mut shell,
        "fact() { if (( $1 <= 1 )); then echo 1; else echo $(( $1 * $(fact $(( $1 - 1 ))) )); fi; }",
    );
    assert_eq!(out(&mut shell, "fact 5"), "120\n");
    assert_eq!(
        out(
            &mut shell,
            "args() { for a; do echo \"<$a>\"; done; }; args 'a b' c"
        ),
        "<a b>\n<c>\n"
    );
    assert_eq!(
        out(&mut shell, "s() { shift; echo $1 $#; }; s a b c"),
        "b 2\n"
    );
}

#[test]
fn deep_recursion_stops_with_an_error() {
    // Function frames live on the shell's stack: give the test the stack of
    // a main thread.
    let handle = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            let mut shell = language_shell();
            run_line(&mut shell, "down() { down; }");
            run_line(&mut shell, "down 2>/dev/null")
        })
        .unwrap();
    assert_eq!(handle.join().unwrap(), 1);
}

#[test]
fn blocks_take_redirects_and_join_pipelines() {
    let mut shell = language_shell();
    assert_eq!(out(&mut shell, "{ echo a; echo b; } | count"), "2\n");
    assert_eq!(
        out(&mut shell, "for w in x y; do echo $w; done | upper"),
        "X\nY\n"
    );
    assert_eq!(
        out(
            &mut shell,
            "printf '1 one\\n2 two\\n' | while read n word; do echo $word$n; done"
        ),
        "one1\ntwo2\n"
    );
    let dir = temp_dir("blocks");
    let file = dir.join("out.txt").display().to_string();
    run_line(
        &mut shell,
        &format!("if true; then echo in-file; fi > {file}"),
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "in-file\n");
    assert_eq!(
        out(
            &mut shell,
            &format!("while read line; do echo \"[$line]\"; done < {file}")
        ),
        "[in-file]\n"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn subshells_do_not_leak_state() {
    let mut shell = language_shell();
    assert_eq!(
        out(&mut shell, "v=1; (v=2; cd /; echo $v $PWD); echo $v"),
        "2 /\n1\n"
    );
    assert_eq!(shell.cwd, std::env::temp_dir());
    assert_eq!(run_line(&mut shell, "(exit 4)"), 4);
    assert_eq!(shell.exit_requested, None);
}

#[test]
fn loop_control_outside_a_loop_fails() {
    let mut shell = language_shell();
    assert_eq!(run_line(&mut shell, "break 2>/dev/null"), 1);
    assert_eq!(run_line(&mut shell, "local x 2>/dev/null"), 1);
    // `$(break)` runs in a copy: the loop around goes on.
    assert_eq!(
        out(
            &mut shell,
            "for i in 1 2; do x=$(break 2>/dev/null); echo $i; done"
        ),
        "1\n2\n"
    );
    // A top-level `return` does not stick to the next line.
    run_line(&mut shell, "return 5");
    assert_eq!(out(&mut shell, "echo after"), "after\n");
}

#[test]
fn redirected_blocks_pass_their_descriptors_to_each_command() {
    let dir = temp_dir("stage-fds");
    let mut shell = language_shell();
    let file = dir.join("f").display().to_string();
    run_line(&mut shell, &format!("{{ echo a; x=1; echo $x; }} > {file}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\n1\n");
    run_line(&mut shell, &format!("{{ echo x >&3; }} 3>{file}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x\n");
    // A closed descriptor stays closed for the commands inside.
    let line = format!("{{ {{ echo x >&3; }} 3>&-; echo $?; }} 3>{file} 2>/dev/null");
    assert_eq!(out(&mut shell, &line), "1\n");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn builtins_use_the_descriptors_they_were_given() {
    let dir = temp_dir("fd-views");
    let mut shell = language_shell();
    let file = dir.join("f").display().to_string();
    run_line(&mut shell, &format!("{{ echo a; printf b; }} > {file}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "a\nb");
    assert_eq!(
        out(&mut shell, &format!("{{ read l; echo $l; }} < {file}")),
        "a\n"
    );
    assert_eq!(out(&mut shell, "printf 'a\\nb\\n' | count"), "2\n");
    // `exec cmd` takes the streams of its `StdIo` away.
    assert_eq!(out(&mut shell, "x=$(exec echo hi); echo $x"), "hi\n");
    run_line(&mut shell, &format!("(exec echo sub) > {file}"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "sub\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn at_a_gives_the_attributes_of_a_variable() {
    let mut shell = language_shell();
    let setup = "declare -a a=(x y); declare -A m; declare -i n; declare -ilx q=1; \
                 readonly q; declare -n r=q; export E=1; declare -u U=a; s=1";
    run_line(&mut shell, setup);
    for (source, expected) in [
        ("${a@a}", "a"),
        ("${a[1]@a}", "a"),
        ("${m@a}", "A"),
        ("${n@a}", "i"),
        ("${q@a}", "irxl"),
        ("${r@a}", "irxl"),
        ("${E@a} ${U@a}", "x u"),
        ("${s@a}|${unset@a}|${?@a}", "||"),
    ] {
        let line = format!("echo \"{source}\"");
        assert_eq!(out(&mut shell, &line), format!("{expected}\n"), "{source}");
    }
    for (source, expected) in [
        ("\"${a[@]@a}\"", "<a><a>"),
        ("\"${a[*]@a}\"", "<a a>"),
        ("\"${m[@]@a}\"", "<A>"),
        ("\"${n[@]@a}\"", "<i>"),
        ("x \"${s[@]@a}\"", "<x>"),
    ] {
        let line = format!("printf '<%s>' {source}");
        assert_eq!(out(&mut shell, &line), expected, "{source}");
    }
    let line = "f() { local -i l=1; echo ${l@a}; }; f; set -- p q; echo \"${1@a}|${@@a}\"";
    assert_eq!(out(&mut shell, line), "i\n| \n");
    let line = "(set -u; echo ${unset@a}; echo no) 2>/dev/null; echo $?";
    assert_ne!(out(&mut shell, line), "0\n");
    assert!(!out(&mut shell, line).contains("no"));
}
