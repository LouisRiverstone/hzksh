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

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-exec-{name}-{}", std::process::id()));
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
    assert_eq!(run_line(&mut shell, "echo a && ; echo b"), 1);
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
    assert_eq!(shell.jobs.take_finished(), ["[1]  done  sleep 0.3"]);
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
