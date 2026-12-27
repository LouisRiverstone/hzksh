use std::sync::Arc;

use hzksh_api::{
    Candidate, Completer as ApiCompleter, CompletionCtx, Plugin, PluginConfig, PluginError,
    Registry,
};

use super::*;

#[test]
fn splits_the_current_command_into_words() {
    let line = split("ls -l | git che");
    assert_eq!(line.words, ["git", "che"]);
    assert_eq!(line.word_start, 12);
    let trailing = split("git ");
    assert_eq!(trailing.words, ["git", ""]);
    assert_eq!(trailing.word_start, 4);
    let quoted = split("cat 'my fi");
    assert_eq!(quoted.words, ["cat", "my fi"]);
    assert_eq!(quoted.quote, Some('\''));
    assert_eq!(quoted.word_start, 4);
    let escaped = split(r"cat my\ fi");
    assert_eq!(escaped.words, ["cat", "my fi"]);
    let redirect = split("echo hi >ou");
    assert_eq!(redirect.words, ["echo", "hi", "ou"]);
    assert_eq!(redirect.word_start, 9);
}

#[test]
fn escapes_special_characters_but_not_home() {
    assert_eq!(escape("~/my file (1).txt"), r"~/my\ file\ \(1\).txt");
    assert_eq!(escape("plain/path"), "plain/path");
}

fn tree(name: &str) -> hzksh_testdir::TempDir {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-complete-{name}-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&dir);
    for sub in ["src", "Spec", ".hidden", "docs"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    std::fs::write(dir.join("setup.sh"), "").unwrap();
    std::fs::write(dir.join("src/main.rs"), "").unwrap();
    dir
}

#[test]
fn path_completion_rules() {
    let dir = tree("t1");
    let names = |word: &str, dirs_only: bool| -> Vec<String> {
        paths(word, &dir, None, dirs_only, &PathLook::plain())
            .into_iter()
            .map(|i| i.value)
            .collect()
    };
    assert_eq!(names("s", false), ["setup.sh", "src/"]);
    assert_eq!(names("s", true), ["src/"]);
    assert_eq!(names("sp", false), ["Spec/"], "case-insensitive fallback");
    assert_eq!(names(".h", false), [".hidden/"]);
    assert_eq!(names("src/m", false), ["src/main.rs"]);
    assert!(names("", false).iter().all(|n| !n.starts_with('.')));
    let home = paths(
        "~/do",
        Path::new("/"),
        Some(&dir),
        false,
        &PathLook::plain(),
    );
    assert_eq!(home[0].value, "~/docs/");
    assert!(!home[0].complete, "a directory keeps completing");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn path_candidates_get_icons_and_ls_colors() {
    let dir = tree("t1-look");
    let look = PathLook {
        ls_colors: Some(lscolors::LsColors::from_string(
            crate::theme::DEFAULT_LS_COLORS,
        )),
        icons: true,
    };
    let found = paths("sr", &dir, None, false, &look);
    let src = &found[0];
    assert_eq!(src.value, "src/");
    assert_eq!(src.display, "\u{f07b} src/");
    assert_eq!(src.matched, [2, 3], "the match skips the icon");
    let blue_bold = nu_ansi_term::Color::Blue.bold();
    assert_eq!(src.style, Some(blue_bold));
    let suggestion = suggestion(src.clone(), &split("cd sr"), 5);
    assert_eq!(suggestion.match_indices, Some(vec![2, 3]));
    std::fs::remove_dir_all(dir).unwrap();
}

struct Branches;
impl ApiCompleter for Branches {
    fn complete(&self, ctx: &CompletionCtx<'_>) -> Result<Vec<Candidate>, PluginError> {
        if ctx.words.get(1).map(String::as_str) != Some("checkout") {
            return Ok(Vec::new());
        }
        Ok(vec![
            Candidate::described("main", "branch"),
            Candidate::new("feature"),
        ])
    }
}

struct GitPlugin;
impl Plugin for GitPlugin {
    fn name(&self) -> &'static str {
        "test-git"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.completer("git", Branches);
        Ok(())
    }
}

fn completer(cwd: PathBuf) -> ShellCompleter {
    let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(GitPlugin)];
    let loaded = crate::plugin_host::PluginHost::load(&plugins, &HashMap::new(), |_| true);
    let state = CompletionState {
        cwd,
        aliases: HashMap::from([("gco".to_owned(), "git checkout".to_owned())]),
        builtins: vec!["cd".to_owned()],
        vars: vec!["HOME".to_owned(), "HZK".to_owned(), "PATH".to_owned()],
        ..CompletionState::default()
    };
    ShellCompleter {
        commands: CommandIndex::with_names(&["cd", "gco", "git", "grep"]),
        state: Arc::new(RwLock::new(state)),
        plugins: Arc::new(loaded.host),
    }
}

fn values(completer: &ShellCompleter, text: &str) -> Vec<String> {
    completer
        .items(&split(text))
        .into_iter()
        .map(|i| i.value)
        .collect()
}

#[test]
fn completes_commands_vars_plugins_and_aliases() {
    let dir = tree("t2");
    let completer = completer(dir.to_path_buf());
    assert_eq!(values(&completer, "g"), ["gco", "git", "grep"]);
    assert_eq!(values(&completer, "FOO=1 gi"), ["git"]);
    assert_eq!(values(&completer, "echo $H"), ["$HOME", "$HZK"]);
    assert_eq!(values(&completer, "git checkout ma"), ["main"]);
    assert_eq!(
        values(&completer, "gco f"),
        ["feature"],
        "alias expands to git checkout"
    );
    assert_eq!(values(&completer, "sudo git checkout m"), ["main"]);
    assert_eq!(
        values(&completer, "git add s"),
        ["setup.sh", "src/"],
        "empty plugin answer → files"
    );
    assert_eq!(values(&completer, "cd s"), ["src/"]);
    let alias = completer.items(&split("gco"));
    assert_eq!(alias[0].description.as_deref(), Some("git checkout"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn candidates_show_the_icon_of_their_kind() {
    use hzksh_api::icons::{KIND_ALIAS, KIND_BUILTIN, KIND_FUNCTION, KIND_VARIABLE};
    let dir = tree("t6");
    let completer = completer(dir.to_path_buf());
    if let Ok(mut state) = completer.state.write() {
        state.functions = vec!["greet".to_owned()];
    }
    let completer = ShellCompleter {
        commands: CommandIndex::with_names(&["cd", "gco", "greet"]),
        ..completer
    };
    let shown = |text: &str| -> Vec<(String, Vec<usize>)> {
        completer
            .items(&split(text))
            .into_iter()
            .map(|i| (i.display, i.matched))
            .collect()
    };
    assert_eq!(
        shown("g"),
        [
            (format!("{KIND_ALIAS} gco"), vec![2]),
            (format!("{KIND_FUNCTION} greet"), vec![2]),
        ]
    );
    assert_eq!(shown("c")[0].0, format!("{KIND_BUILTIN} cd"));
    assert_eq!(
        shown("echo $HZ")[0],
        (format!("{KIND_VARIABLE} $HZK"), vec![2, 3, 4])
    );
    // Candidates of a plugin without a kind stay as they are.
    assert_eq!(shown("git checkout ma")[0], ("main".to_owned(), vec![0, 1]));
    // No Nerd Font: no kind icons.
    if let Ok(mut state) = completer.state.write() {
        state.glyphs = crate::theme::Icons::from_config(
            &crate::config::Config::parse("icons = \"unicode\"").unwrap(),
        );
    }
    assert_eq!(shown("g")[0], ("gco".to_owned(), vec![0]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn suggestions_replace_the_word_and_quote_it() {
    let dir = tree("t3");
    std::fs::write(dir.join("my file.txt"), "").unwrap();
    let mut completer = completer(dir.to_path_buf());
    let result = completer.complete("cat my", 6);
    let first = &result.suggestions()[0];
    assert_eq!(first.value, r"my\ file.txt");
    assert_eq!((first.span.start, first.span.end), (4, 6));
    assert!(first.append_whitespace);
    let var = completer.complete("echo $HZ", 8);
    assert_eq!(var.suggestions()[0].value, "$HZK");
    let quoted = completer.complete("cat 'my", 7);
    assert_eq!(quoted.suggestions()[0].value, "'my file.txt'");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn complete_definitions_win_over_plugins() {
    let dir = tree("t-spec");
    let completer = completer(dir.to_path_buf());
    if let Ok(mut state) = completer.state.write() {
        let words = crate::shell::CompleteSpec {
            words: vec!["start".to_owned(), "status".to_owned(), "stop".to_owned()],
            ..Default::default()
        };
        let dirs = crate::shell::CompleteSpec {
            dirs: true,
            ..Default::default()
        };
        state.specs.insert("svc".to_owned(), words.clone());
        state.specs.insert("git".to_owned(), words);
        state.specs.insert("goto".to_owned(), dirs);
    }
    assert_eq!(values(&completer, "svc sta"), ["start", "status"]);
    assert_eq!(values(&completer, "git st"), ["start", "status", "stop"]);
    assert_eq!(values(&completer, "goto s"), ["src/"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn letters_in_order_find_a_candidate_when_no_start_matches() {
    let dir = tree("t-fuzzy");
    let completer = completer(dir.to_path_buf());
    let completer = ShellCompleter {
        commands: CommandIndex::with_names(&["checkout-tool", "cherry", "docker"]),
        ..completer
    };
    let values = |text: &str| -> Vec<String> {
        completer
            .items(&split(text))
            .into_iter()
            .map(|item| item.value)
            .collect()
    };
    assert_eq!(values("che"), ["checkout-tool", "cherry"], "a start wins");
    assert_eq!(values("chk"), ["checkout-tool"]);
    assert_eq!(values("ocker"), ["docker"]);
    assert!(values("x").is_empty(), "one letter only matches a start");
    let found = completer.items(&split("chk"));
    assert_eq!(
        found[0].matched.len(),
        3,
        "the three letters are highlighted"
    );
}

/// Random lines, each cursor position: nothing may panic.
#[test]
fn survives_random_lines_at_every_cursor() {
    const PIECES: &[&str] = &[
        "git ",
        "ls ",
        "cd ",
        "echo ",
        "$",
        "${",
        "}",
        "(",
        ")",
        "[[ ",
        " ]]",
        "'",
        "\"",
        "\\",
        "|",
        "&&",
        ";",
        "~/",
        "/",
        "*",
        "{",
        "é",
        "😀",
        "\t",
        " ",
        "-",
        "--",
        "=",
        "#",
        "<<",
        ">",
        "a",
        "$(",
        "`",
        "if ",
        "then ",
        "fi",
        "C:\\Users",
    ];
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = |n: usize| {
        seed ^= seed >> 12;
        seed ^= seed << 25;
        seed ^= seed >> 27;
        usize::try_from(seed.wrapping_mul(0x2545_f491_4f6c_dd1d) % n as u64).unwrap_or(0)
    };
    let shared = completer(std::env::temp_dir());
    for _ in 0..150 {
        let len = next(12) + 1;
        let line: String = (0..len).map(|_| PIECES[next(PIECES.len())]).collect();
        let cursors = line.char_indices().map(|(i, _)| i).chain([line.len()]);
        for cursor in cursors {
            let _ = values(&shared, &line[..cursor]);
            let mut owned = completer(std::env::temp_dir());
            let _ = owned.complete(&line, cursor);
        }
    }
}

#[test]
fn kill_offers_processes_by_their_command_and_inserts_the_pid() {
    // A process of this test only, stopped by the pid it was given.
    let mut child = std::process::Command::new("sleep")
        .arg("98765")
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    // Under load the child may not have run `exec` yet: until then its
    // command line is the test binary's.
    let cmdline = format!("/proc/{pid}/cmdline");
    for _ in 0..200 {
        if std::fs::read(&cmdline).is_ok_and(|bytes| bytes.starts_with(b"sleep")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let completer = completer(std::env::temp_dir());
    let found = completer.items(&split("kill sleep 98765"));
    let _ = child.kill();
    let _ = child.wait();
    let item = found
        .iter()
        .find(|item| item.value == pid)
        .expect("the child is offered");
    assert_eq!(item.display, "sleep 98765");
    assert!(
        item.description
            .as_deref()
            .is_some_and(|text| text.starts_with(&pid))
    );
    // Options and jobs are not processes.
    assert!(
        values(&completer, "kill -")
            .iter()
            .all(|value| value.starts_with('-'))
    );
}

#[test]
fn chmod_offers_modes_with_what_they_do() {
    let completer = completer(std::env::temp_dir());
    let found = completer.items(&split("chmod +"));
    let item = found
        .iter()
        .find(|item| item.value == "+x")
        .expect("+x offered");
    assert_eq!(item.description.as_deref(), Some("everyone may run it"));
    let numeric = completer.items(&split("chmod -R 7"));
    assert!(numeric.iter().any(|item| item.value == "755"));
    // After the mode come the files.
    assert!(
        completer
            .items(&split("chmod +x "))
            .iter()
            .all(|item| item.value != "+x")
    );
}

#[test]
fn an_alias_of_assignments_only_completes_the_command_after_it() {
    let dir = tree("t-assign");
    let completer = completer(dir.to_path_buf());
    if let Ok(mut state) = completer.state.write() {
        state
            .aliases
            .insert("dbg".to_owned(), "RUST_LOG=debug".to_owned());
    }
    assert_eq!(values(&completer, "dbg gi"), ["git"]);
    // Used to panic: `chmod` is the command once the alias is gone.
    assert!(values(&completer, "dbg chmod").is_empty());
    assert!(values(&completer, "dbg chmod ").contains(&"+x".to_owned()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn variables_in_the_directory_part_are_looked_into() {
    let dir = tree("t-vars");
    std::fs::write(dir.join("src/a b.rs"), "").unwrap();
    let mut completer = completer(PathBuf::from("/"));
    if let Ok(mut state) = completer.state.write() {
        state
            .values
            .insert("TREE".to_owned(), dir.to_string_lossy().into_owned());
    }
    let mut inserted = |text: &str| -> Vec<String> {
        completer
            .complete(text, text.len())
            .suggestions()
            .iter()
            .map(|s| s.value.clone())
            .collect()
    };
    assert_eq!(inserted("cat $TREE/set"), ["$TREE/setup.sh"]);
    assert_eq!(inserted("cat ${TREE}/src/a"), [r"${TREE}/src/a\ b.rs"]);
    assert_eq!(inserted("cat \"$TREE/src/a"), ["\"$TREE/src/a b.rs\""]);
    assert!(inserted("cat '$TREE/set").is_empty(), "plain text in '...'");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn values_put_inside_open_quotes_are_escaped() {
    let dir = tree("t-quotes");
    std::fs::write(dir.join("it's"), "").unwrap();
    std::fs::write(dir.join("a$b`c.txt"), "").unwrap();
    let mut completer = completer(dir.to_path_buf());
    let mut inserted = |text: &str| -> String {
        completer.complete(text, text.len()).suggestions()[0]
            .value
            .clone()
    };
    assert_eq!(inserted("cat 'it"), r"'it'\''s'");
    assert_eq!(inserted("cat \"a"), r#""a\$b\`c.txt""#);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wrappers_give_way_to_the_command_they_run() {
    let cases: [(&str, &[&str]); 16] = [
        ("sudo -E apt i", &["apt", "i"]),
        ("sudo -u bob -H -- git ch", &["git", "ch"]),
        ("sudo -ubob git ch", &["git", "ch"]),
        ("doas -u root git ch", &["git", "ch"]),
        ("env -i -u BAR FOO=1 git ch", &["git", "ch"]),
        ("nohup nice -n 5 ionice -c 2 -n 7 git ch", &["git", "ch"]),
        ("timeout -s KILL -k 2 5 cargo b", &["cargo", "b"]),
        ("time watch -d -n 2 git st", &["git", "st"]),
        ("xargs -0 -n 1 -I X git ch", &["git", "ch"]),
        ("exec command stdbuf -o L git ch", &["git", "ch"]),
        (
            "chrt -r 10 taskset -c 0-3 strace -f -o f git ch",
            &["git", "ch"],
        ),
        ("with A B -- git ch", &["git", "ch"]),
        ("sudo gi", &["gi"]),
        // The cursor is still on the wrapper's own words.
        ("sudo -u ", &["sudo", "-u", ""]),
        ("timeout ", &["timeout", ""]),
        ("with A ", &["with", "A", ""]),
    ];
    for (line, expected) in cases {
        let mut words = split(line).words;
        skip_wrappers(&mut words);
        assert_eq!(words, expected, "{line}");
    }
}

#[test]
fn completes_the_command_behind_a_wrapper() {
    let dir = tree("t-wrap");
    let completer = completer(dir.to_path_buf());
    for line in [
        "sudo -E git checkout ma",
        "env FOO=1 git checkout ma",
        "timeout 5 git checkout ma",
    ] {
        assert_eq!(values(&completer, line), ["main"], "{line}");
    }
    assert_eq!(values(&completer, "sudo -E gi"), ["git"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_reply_with_a_trailing_space_is_a_finished_word() {
    let reply = ["add ", "opt=", "a b  "].map(str::to_owned).to_vec();
    let found: Vec<(String, bool)> = super::from_reply(reply, "")
        .into_iter()
        .map(|item| (item.value, item.complete))
        .collect();
    assert_eq!(
        found,
        [("add", true), ("opt=", false), ("a b ", true)].map(|(v, c)| (v.to_owned(), c))
    );
}
