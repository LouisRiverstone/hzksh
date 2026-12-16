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
    assert_eq!(out(&mut shell, "alias hi"), "hi='echo hello'\n");
    assert_eq!(shell.abbreviations["gco"], "git checkout");
    run_line(&mut shell, "unalias hi; abbr -e gco");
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
    assert_eq!(run_line(&mut shell, "[ a = a"), 1);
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
    let traced = out(&mut shell, "set -x; A=1 echo 'a b' 2>&1");
    assert_eq!(traced, "+ A=1 echo 'a b'\na b\n");
}

#[test]
fn noclobber_keeps_existing_files() {
    let dir = std::env::temp_dir().join(format!("hzksh-noclobber-{}", std::process::id()));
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
