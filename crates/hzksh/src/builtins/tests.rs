use std::sync::{Arc, Mutex};

use hzksh_api::{Command, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry};

use crate::exec::{capture, run_line};
use crate::plugin_host::PluginHost;
use crate::shell::{Shell, Vars};

fn shell() -> Shell {
    let mut shell = Shell::new(Vars::from_env(), std::env::temp_dir());
    super::install(&mut shell);
    shell
}

fn out(shell: &mut Shell, source: &str) -> String {
    capture(shell, source).unwrap()
}

#[test]
fn echo_flags_and_escapes() {
    let mut shell = shell();
    assert_eq!(
        out(&mut shell, r"echo -n a; echo 'b\tc'; echo -E 'd\n'"),
        "ab\tc\nd\\n\n"
    );
}

#[test]
fn cd_moves_and_returns() {
    let mut shell = shell();
    let start = shell.cwd.clone();
    run_line(&mut shell, "cd /");
    assert_eq!(shell.cwd, std::path::Path::new("/"));
    assert_eq!(
        out(&mut shell, "cd - >/dev/null; pwd").trim(),
        start.to_string_lossy()
    );
    run_line(&mut shell, "cd /");
    assert_eq!(
        run_line(&mut shell, "cd /definitely/missing 2>/dev/null"),
        1
    );
    run_line(&mut shell, &format!("cd {}", start.display()));
}

#[test]
fn export_and_unset() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "export HZ_T=1; sh -c 'echo $HZ_T'"), "1\n");
    run_line(&mut shell, "export HZ_T=1; unset HZ_T");
    assert!(shell.vars.get("HZ_T").is_none());
    assert!(out(&mut shell, "export").contains("export HOME="));
}

#[test]
fn alias_and_abbr() {
    let mut shell = shell();
    run_line(&mut shell, "alias hi='echo hello'; abbr gco git checkout");
    assert_eq!(out(&mut shell, "hi you"), "hello you\n");
    assert_eq!(out(&mut shell, "alias hi"), "alias hi='echo hello'\n");
    assert_eq!(shell.abbreviations["gco"], "git checkout");
    run_line(&mut shell, "abbr -g L='| less'; abbr gcm=git commit -m");
    assert!(shell.global_abbreviations.contains("L"));
    assert_eq!(shell.abbreviations["gcm"], "git commit -m");
    run_line(&mut shell, "abbr L=x");
    assert!(!shell.global_abbreviations.contains("L"), "redefined plain");
    run_line(&mut shell, "unalias hi; abbr -e gco L gcm");
    assert!(shell.aliases.is_empty() && shell.abbreviations.is_empty());
}

#[test]
fn bind_validates_keys() {
    let mut shell = shell();
    assert_eq!(run_line(&mut shell, "bind ctrl-g lazygit"), 0);
    assert_eq!(run_line(&mut shell, "bind alt-e --edit nvim"), 0);
    assert_eq!(shell.user_bindings.len(), 2);
    assert!(shell.user_bindings[1].edit);
    assert_eq!(run_line(&mut shell, "bind hyper-x x 2>/dev/null"), 1);
    assert_eq!(
        out(&mut shell, "bind"),
        "bind ctrl-g lazygit\nbind alt-e --edit nvim\n",
        "the listing can be pasted back"
    );
}

#[test]
fn test_builtin_in_conditions() {
    let mut shell = shell();
    assert_eq!(
        out(&mut shell, "[ -d / ] && echo dir; test 1 -gt 2 || echo no"),
        "dir\nno\n"
    );
    // An expression it cannot read is status 2, as in bash.
    assert_eq!(run_line(&mut shell, "[ a = a"), 2);
}

#[test]
fn transform_e_decodes_control_escapes() {
    let mut shell = shell();
    let source = r#"x='a\cAb'; printf %s "${x@E}""#;
    assert_eq!(out(&mut shell, source), "a\x01b");
}

#[test]
fn printf_star_width_and_status() {
    let mut shell = shell();
    assert_eq!(
        out(&mut shell, "printf -v x '%*s' -3 a; echo \"$x.\""),
        "a  .\n"
    );
    assert_eq!(out(&mut shell, "printf '%d' ''; echo \" $?\""), "0 1\n");
    assert_eq!(
        out(&mut shell, "printf '[%*d]' 3000000000 5; echo $?"),
        "[5]1\n"
    );
}

#[test]
fn reference_condition() {
    let mut shell = shell();
    let source = "x=1; declare -n r=x; [ -R r ]; echo $?; [ -R x ]; echo $?; \
                  [ -R nothing ]; echo $?; [[ -R r ]]; echo $?; [[ ! -R x ]]; echo $?";
    assert_eq!(out(&mut shell, source), "0\n1\n1\n0\n0\n");
}

#[test]
fn test_t_checks_for_a_terminal() {
    let mut shell = shell();
    assert_eq!(run_line(&mut shell, "[ -t 99 ]"), 1);
    assert_eq!(run_line(&mut shell, "[ -t x ]"), 1);
}

#[test]
fn type_and_exit() {
    let mut shell = shell();
    run_line(&mut shell, "alias l=ls");
    let text = out(&mut shell, "type l cd sh");
    assert!(
        text.starts_with("l is an alias for ls\ncd is a shell builtin\nsh is /"),
        "{text}"
    );
    run_line(&mut shell, "exit 4");
    assert_eq!(shell.exit_requested, Some(4));
}

#[test]
fn auto_cd_into_directories() {
    let mut shell = shell();
    let start = shell.cwd.clone();
    run_line(&mut shell, "/");
    assert_eq!(shell.cwd, std::path::Path::new("/"));
    run_line(&mut shell, &format!("cd {}", start.display()));
}

struct Greet;
impl Command for Greet {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn hzksh_api::Shell,
    ) -> Result<i32, PluginError> {
        let who = shell.var("WHO").unwrap_or_default();
        writeln!(io.stdout, "hi {who} {}", args[1..].join(" "))
            .map_err(|e| PluginError::new("IO", e.to_string()))?;
        Ok(0)
    }
}

struct NotFound;
impl Command for NotFound {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        _: &mut dyn hzksh_api::Shell,
    ) -> Result<i32, PluginError> {
        writeln!(io.stdout, "missing {}", args[1])
            .map_err(|e| PluginError::new("IO", e.to_string()))?;
        Ok(127)
    }
}

struct Recorder(Arc<Mutex<Vec<String>>>);
impl hzksh_api::Hook for Recorder {
    fn call(&self, event: &HookEvent<'_>, _: &mut dyn hzksh_api::Shell) -> Result<(), PluginError> {
        if let HookEvent::Chpwd { new, .. } = event {
            self.0.lock().unwrap().push(new.display().to_string());
        }
        Ok(())
    }
}

struct TestPlugin(Arc<Mutex<Vec<String>>>);
impl Plugin for TestPlugin {
    fn name(&self) -> &'static str {
        "test"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("greet", Greet);
        registry.command(crate::exec::NOT_FOUND_HANDLER, NotFound);
        registry.hook(Recorder(Arc::clone(&self.0)));
        Ok(())
    }
}

#[test]
fn plugin_commands_handlers_and_hooks() {
    let visited = Arc::new(Mutex::new(Vec::new()));
    let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(TestPlugin(Arc::clone(&visited)))];
    let mut shell = shell();
    shell.plugins = Arc::new(PluginHost::load(&plugins, &Default::default(), |_| true).host);

    assert_eq!(out(&mut shell, "WHO=you greet a b | cat"), "hi you a b\n");
    assert_eq!(
        out(&mut shell, "nonexistent-zz arg"),
        "missing nonexistent-zz\n"
    );
    assert_eq!(shell.last_status, 127);

    let start = shell.cwd.clone();
    run_line(&mut shell, "cd /");
    run_line(&mut shell, &format!("cd {}", start.display()));
    assert_eq!(visited.lock().unwrap()[0], "/");
}

#[test]
fn every_bundled_git_alias_parses() {
    for (name, value) in hzksh_plugin_git::ALIASES {
        let parsed = crate::parse::parse(value, &|_| None);
        assert!(parsed.is_ok(), "{name}: {value}: {parsed:?}");
    }
}

#[test]
fn set_x_traces_expanded_commands() {
    let mut shell = shell();
    // The trace goes to the shell's stderr, before the command's own
    // redirections: the group's `2>&1` catches it, the command's would not.
    let traced = out(&mut shell, "{ set -x; A=1 echo 'a b'; set +x; } 2>&1");
    assert_eq!(traced, "+ A=1 echo 'a b'\na b\n+ set +x\n");
}

#[test]
fn noclobber_keeps_existing_files() {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-noclobber-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("f");
    let mut shell = shell();
    let script = format!(
        "set -C; echo 1 > {0}; echo 2 > {0} 2>/dev/null; echo $?; echo 3 >| {0}; cat {0}",
        file.display()
    );
    assert_eq!(out(&mut shell, &script), "1\n3\n");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn set_replaces_positional_parameters_and_shows_flags() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "set -- a 'b c'; echo $# \"$2\""), "2 b c\n");
    assert_eq!(out(&mut shell, "set x y; echo $1$2"), "xy\n");
    assert_eq!(out(&mut shell, "set -eu; echo $-; set +eu"), "eu\n");
    run_line(&mut shell, "set -o bogus 2>/dev/null");
    assert_eq!(shell.last_status, 1);
}

#[test]
fn eval_runs_its_arguments_with_redirections() {
    let mut shell = shell();
    assert_eq!(out(&mut shell, "eval 'A=5; echo $A'"), "5\n");
    assert_eq!(
        out(&mut shell, "x='echo one; echo two'; eval \"$x\" | wc -l"),
        "2\n"
    );
}

#[test]
fn command_skips_functions_and_names_targets() {
    let mut shell = shell();
    assert_eq!(
        out(
            &mut shell,
            "true(){ echo F; }; true; command true && echo B"
        ),
        "F\nB\n"
    );
    assert_eq!(
        out(
            &mut shell,
            "command -v cd if; command -v hzksh-nope; echo $?"
        ),
        "cd\nif\n1\n"
    );
    let found = out(&mut shell, "command -v sh");
    assert!(
        found.starts_with('/') && found.trim_end().ends_with("/sh"),
        "{found}"
    );
}

#[test]
fn type_lists_every_match() {
    let mut shell = shell();
    assert_eq!(
        out(&mut shell, "type -t cd if; type -t hzksh-nope; echo $?"),
        "builtin\nkeyword\n1\n"
    );
    let all = out(&mut shell, "type -a echo");
    assert!(
        all.starts_with("echo is a shell builtin\necho is /"),
        "{all}"
    );
}

#[test]
fn hash_remembers_and_forgets() {
    let mut shell = shell();
    run_line(&mut shell, "hash -r; hash sh");
    assert!(out(&mut shell, "hash").contains("sh=/"));
    assert_eq!(
        out(
            &mut shell,
            "hash -r; hash; hash hzksh-nope 2>/dev/null; echo $?"
        ),
        "1\n"
    );
}

#[test]
fn pushd_popd_and_dirs_keep_a_stack() {
    let mut shell = shell();
    run_line(&mut shell, "cd /");
    let script = "HOME=/nohome; pushd /usr >/dev/null; pushd /etc; dirs -v; pushd >/dev/null; pwd; \
                  popd >/dev/null; pwd; echo ~+ ~-";
    assert_eq!(
        out(&mut shell, script),
        "/etc /usr /\n 0  /etc\n 1  /usr\n 2  /\n/usr\n/etc\n/etc /usr\n"
    );
    run_line(&mut shell, "dirs -c; popd 2>/dev/null");
    assert_eq!(shell.last_status, 1);
}

#[test]
fn special_variables() {
    let mut shell = shell();
    let random = out(&mut shell, "echo $RANDOM $RANDOM");
    let values: Vec<u32> = random
        .split_whitespace()
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(
        values.iter().all(|v| *v < 32768) && values[0] != values[1],
        "{random}"
    );
    assert_eq!(out(&mut shell, "echo $SECONDS"), "0\n");
    let ppid = std::os::unix::process::parent_id().to_string();
    assert_eq!(out(&mut shell, "echo $PPID").trim(), ppid);
}

/// A shell whose history is `entries` (oldest first) plus the `fc` line.
fn shell_with_history(entries: &[&str], current: &str) -> Shell {
    let mut shell = shell();
    let mut newest_first: Vec<String> = entries.iter().map(|e| (*e).to_owned()).collect();
    newest_first.push(current.to_owned());
    newest_first.reverse();
    shell.history = Some(Box::new(MemoryHistory(std::cell::RefCell::new(
        newest_first,
    ))));
    shell
}

/// A history kept in memory, newest first; entry numbers count from the
/// oldest.
struct MemoryHistory(std::cell::RefCell<Vec<String>>);

impl crate::shell::HistoryStore for MemoryHistory {
    fn entries(&self, limit: usize, _: Option<&std::path::Path>) -> Vec<(i64, String)> {
        let entries = self.0.borrow();
        let count = entries.len() as i64;
        (0..)
            .zip(entries.iter())
            .take(limit)
            .map(|(i, e)| (count - i, e.clone()))
            .collect()
    }
    fn clear(&self) -> Result<(), String> {
        self.0.borrow_mut().clear();
        Ok(())
    }
    fn delete(&self, number: i64) -> Result<bool, String> {
        let mut entries = self.0.borrow_mut();
        let Some(index) = usize::try_from(entries.len() as i64 - number)
            .ok()
            .filter(|i| *i < entries.len())
        else {
            return Ok(false);
        };
        entries.remove(index);
        Ok(true)
    }
}

#[test]
fn fc_lists_and_reruns_history() {
    let mut shell = shell_with_history(&["echo one", "echo two"], "fc -l");
    assert_eq!(
        out(&mut shell, "fc -l"),
        "    1  echo one\n    2  echo two\n"
    );
    // One number: from there to the newest.
    assert_eq!(out(&mut shell, "fc -ln 1"), "\techo one\n\techo two\n");
    assert_eq!(out(&mut shell, "fc -ln -1"), "\techo two\n");
    assert_eq!(out(&mut shell, "fc -ln 1 1"), "\techo one\n");
    assert_eq!(
        out(&mut shell, "fc -lr"),
        "    2  echo two\n    1  echo one\n"
    );
    assert_eq!(out(&mut shell, "fc -s two=three 2>/dev/null"), "three\n");
    assert_eq!(out(&mut shell, "fc -s 'echo o' 2>/dev/null"), "one\n");
    run_line(&mut shell, "fc -l nope 2>/dev/null");
    assert_eq!(shell.last_status, 1);
}

#[test]
fn fc_edits_then_runs() {
    let mut shell = shell_with_history(&["echo one"], "fc");
    assert_eq!(
        out(&mut shell, "fc -e 'sed -i s/one/four/' 2>/dev/null"),
        "four\n"
    );
    assert_eq!(out(&mut shell, "fc -e false 2>/dev/null; echo $?"), "1\n");
}

#[test]
fn readonly_variables_refuse_changes() {
    let mut shell = shell();
    let script = "readonly R=1; (R=2) 2>/dev/null; echo $? $R; unset R 2>/dev/null; echo $?; \
                  export R=3 2>/dev/null; echo $R; readonly -p";
    let output = out(&mut shell, script);
    assert!(output.starts_with("1 1\n1\n1\n"), "{output}");
    assert!(output.contains("declare -r R=\"1\""), "{output}");
}

#[test]
fn declare_sets_attributes() {
    let mut shell = shell();
    let script = "declare -i N=2+3; echo $N; N=N*2; echo $N; declare -p N; \
                  declare -x X=1; sh -c 'echo $X'; declare +x X; sh -c 'echo [$X]'; \
                  typeset -r T=9; (T=1) 2>/dev/null; echo $T";
    assert_eq!(
        out(&mut shell, script),
        "5\n10\ndeclare -i N=\"10\"\n1\n[]\n9\n"
    );
}

#[test]
fn declare_p_of_a_missing_name_says_not_found_and_fails() {
    let mut shell = shell();
    let script = "declare -p hz_missing 2>&1; echo $?; typeset -p hz_missing 2>&1; echo $?; \
                  hz_set=1; declare -p hz_set hz_missing 2>&1; echo $?; \
                  readonly -p hz_missing 2>&1; echo $?";
    assert_eq!(
        out(&mut shell, script),
        "hzksh: declare: hz_missing: not found\n1\n\
         hzksh: typeset: hz_missing: not found\n1\n\
         declare -- hz_set=\"1\"\nhzksh: declare: hz_missing: not found\n1\n0\n"
    );
}

#[test]
fn declare_in_a_function_is_local_unless_global() {
    let mut shell = shell();
    let script = "V=out; f(){ declare V=in; declare -g G=glob; echo $V; }; f; echo $V $G";
    assert_eq!(out(&mut shell, script), "in\nout glob\n");
}

#[test]
fn export_n_stops_exporting() {
    let mut shell = shell();
    assert_eq!(
        out(
            &mut shell,
            "export E=1; export -n E; sh -c 'echo [$E]'; echo $E"
        ),
        "[]\n1\n"
    );
}

#[test]
fn declaration_values_are_not_split() {
    let mut shell = shell();
    let script = "f(){ local x=$(printf 'a b\\nc'); echo \"[$x]\"; }; f; export Y=$(echo 1 2); echo \"[$Y]\"";
    assert_eq!(out(&mut shell, script), "[a b\nc]\n[1 2]\n");
}

#[test]
fn getopts_walks_the_options() {
    let mut shell = shell();
    let script = "set -- -a -b val -cd x -- rest; while getopts 'ab:cd' o; do echo \"$o ${OPTARG:-}\"; done; \
                  shift $((OPTIND-1)); echo \"$*\"";
    assert_eq!(out(&mut shell, script), "a \nb val\nc \nd \nx -- rest\n");
    let silent = "OPTIND=1; set -- -z -b; while getopts ':ab:' o; do echo \"$o $OPTARG\"; done";
    assert_eq!(out(&mut shell, silent), "? z\n: b\n");
    let loud = "OPTIND=1; set -- -z; getopts 'a' o 2>&1; echo $o";
    assert_eq!(out(&mut shell, loud), "hzksh: illegal option -- z\n?\n");
    let attached = "OPTIND=1; getopts 'b:' o -bVALUE file; echo $o=$OPTARG $OPTIND";
    assert_eq!(out(&mut shell, attached), "b=VALUE 2\n");
}

#[test]
fn marks_take_cd_back_to_a_directory() {
    let mut shell = shell();
    let home = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-mark-test-{}", std::process::id())),
    );
    let project = home.join("proj");
    std::fs::create_dir_all(project.join("src")).unwrap();
    shell
        .vars
        .set("XDG_DATA_HOME", &home.join("data").to_string_lossy());
    run_line(&mut shell, &format!("cd {}", project.display()));
    assert_eq!(run_line(&mut shell, "mark api"), 0);
    run_line(&mut shell, "cd /");
    assert_eq!(run_line(&mut shell, "cd @api/src"), 0);
    assert_eq!(shell.cwd, project.join("src"));
    assert_eq!(
        out(&mut shell, "marks").split_whitespace().next(),
        Some("@api")
    );
    assert_eq!(run_line(&mut shell, "cd @nothing 2>/dev/null"), 1);
    assert_eq!(run_line(&mut shell, "unmark api"), 0);
    assert_eq!(run_line(&mut shell, "cd @api 2>/dev/null"), 1);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn with_gives_a_secret_to_one_command_only() {
    let mut shell = shell();
    shell.config = crate::config::Config::parse(
        "[secrets]\nTEST_SECRET = \"printf value-1\"\nAUTO_SECRET = { command = \"printf auto\", for = [\"printenv\"] }\n",
    )
    .unwrap();
    assert_eq!(
        out(&mut shell, "with TEST_SECRET -- printenv TEST_SECRET"),
        "value-1\n"
    );
    assert_eq!(out(&mut shell, "echo \"[${TEST_SECRET-}]\""), "[]\n");
    assert_eq!(out(&mut shell, "printenv AUTO_SECRET"), "auto\n");
    assert_eq!(run_line(&mut shell, "with MISSING -- true 2>/dev/null"), 1);
    assert_eq!(run_line(&mut shell, "with TEST_SECRET 2>/dev/null"), 1);
}

#[test]
fn waitfor_runs_the_command_or_gives_up() {
    let mut shell = shell();
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-waitfor-{}", std::process::id())),
    );
    std::fs::create_dir_all(&dir).unwrap();
    let flag = dir.join("ok");
    std::fs::write(&flag, "").unwrap();
    let flag = flag.display();
    assert_eq!(
        out(&mut shell, &format!("waitfor file {flag} -- echo there")),
        "there\n"
    );
    assert_eq!(
        out(&mut shell, "waitfor cmd 'test 1 = 1' -- echo works"),
        "works\n"
    );
    assert_eq!(
        run_line(
            &mut shell,
            &format!("waitfor -t 300ms file {flag}.no 2>/dev/null")
        ),
        1
    );
    let mut child = std::process::Command::new("sleep")
        .arg("0.3")
        .spawn()
        .unwrap();
    let pid = child.id();
    let reaper = std::thread::spawn(move || child.wait());
    assert_eq!(
        out(&mut shell, &format!("waitfor -t 10s pid {pid}; echo $?")),
        "0\n"
    );
    reaper.join().unwrap().unwrap();
    // No curl or wget: https cannot be checked, and it says so.
    shell.vars.set("PATH", &dir.display().to_string());
    let said = out(
        &mut shell,
        "builtin waitfor url https://example.invalid 2>&1",
    );
    assert!(said.contains("needs curl or wget"), "{said}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn questions_never_wait_away_from_a_terminal() {
    let mut shell = shell();
    assert_eq!(
        out(&mut shell, "ask 'Name?' -d guest </dev/null 2>/dev/null"),
        "guest\n"
    );
    assert_eq!(
        out(&mut shell, "ask 'Name?' </dev/null 2>/dev/null; echo $?"),
        "2\n"
    );
    assert_eq!(
        out(
            &mut shell,
            "confirm 'Delete?' </dev/null 2>/dev/null; echo $?"
        ),
        "1\n"
    );
    assert_eq!(
        out(&mut shell, "choose b a c </dev/null 2>/dev/null"),
        "b\n"
    );
    assert_eq!(
        out(&mut shell, "printf 'x\\ny\\n' | choose 2>/dev/null"),
        "x\n"
    );
    assert_eq!(
        out(&mut shell, "choose </dev/null 2>/dev/null; echo $?"),
        "1\n"
    );
    assert_eq!(
        out(
            &mut shell,
            "spin 'Working' -- sh -c 'echo done; exit 3' </dev/null 2>/dev/null; echo $?"
        ),
        "done\n3\n"
    );
}
