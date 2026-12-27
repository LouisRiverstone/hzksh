use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::exec::{capture, run_line};
use crate::shell::Vars;

/// A shell that notes file operations, in a folder of its own with its
/// own data folder.
fn shell(name: &str) -> (Shell, PathBuf, hzksh_testdir::TempDir) {
    let root = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-undo-{name}-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root);
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let mut shell = Shell::new(Vars::from_env(), work.clone());
    crate::builtins::install(&mut shell);
    shell
        .vars
        .set("HZKSH_DATA_HOME", &root.join("data").to_string_lossy());
    shell.undo.forced = true;
    (shell, work, root)
}

fn write(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn mode(path: &Path) -> u32 {
    path.metadata().unwrap().permissions().mode() & 0o7777
}

fn done(work: &Path) {
    let _ = std::fs::remove_dir_all(work.parent().unwrap());
}

#[test]
fn a_move_goes_back_unless_the_file_changed_after_it() {
    let (mut shell, work, _root) = shell("mv");
    write(&work.join("a"), "one");
    assert_eq!(run_line(&mut shell, "mv a b"), 0);
    assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    assert_eq!(read(&work.join("a")), "one");
    assert!(!work.join("b").exists());

    // Overwriting: the file that was there comes back too.
    write(&work.join("b"), "two");
    run_line(&mut shell, "mv a b");
    assert_eq!(read(&work.join("b")), "one");
    run_line(&mut shell, "undo >/dev/null");
    assert_eq!(read(&work.join("a")), "one");
    assert_eq!(read(&work.join("b")), "two");

    run_line(&mut shell, "mkdir d");
    run_line(&mut shell, "mv a d");
    std::thread::sleep(std::time::Duration::from_millis(20));
    write(&work.join("d/a"), "changed");
    assert_eq!(run_line(&mut shell, "undo 2>/dev/null"), 1);
    assert_eq!(read(&work.join("d/a")), "changed");
    assert!(!work.join("a").exists());
    done(&work);
}

#[test]
fn undoing_one_command_does_not_spoil_the_one_before() {
    let (mut shell, work, _root) = shell("chain");
    write(&work.join("a"), "a");
    std::fs::create_dir_all(work.join("d")).unwrap();
    write(&work.join("d/f"), "f");
    run_line(&mut shell, "mv a b; chmod 600 b; mv d e; mv e/f e/g");
    for _ in 0..4 {
        assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    }
    assert_eq!(read(&work.join("a")), "a");
    assert_eq!(read(&work.join("d/f")), "f");
    assert_eq!(run_line(&mut shell, "undo 2>/dev/null"), 1);
    done(&work);
}

#[test]
fn a_small_file_removed_comes_back_with_its_mode() {
    let (mut shell, work, _root) = shell("rm");
    let file = work.join("notes.txt");
    write(&file, "keep me");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink("notes.txt", work.join("link")).unwrap();
    assert_eq!(run_line(&mut shell, "rm -f notes.txt link missing"), 0);
    assert!(!file.exists());
    assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    assert_eq!(read(&file), "keep me");
    assert_eq!(mode(&file), 0o640);
    assert_eq!(
        std::fs::read_link(work.join("link")).unwrap(),
        PathBuf::from("notes.txt")
    );
    // A folder with files inside is not kept: nothing to undo.
    std::fs::create_dir_all(work.join("full")).unwrap();
    write(&work.join("full/x"), "x");
    run_line(&mut shell, "rm -r full");
    assert!(!work.join("full").exists());
    assert_eq!(run_line(&mut shell, "undo 2>/dev/null"), 1);
    done(&work);
}

#[test]
fn new_folders_leave_only_while_empty() {
    let (mut shell, work, _root) = shell("mkdir");
    run_line(&mut shell, "mkdir -p a/b/c");
    assert!(work.join("a/b/c").is_dir());
    assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    assert!(!work.join("a").exists());

    run_line(&mut shell, "mkdir -p a/b");
    write(&work.join("a/b/file"), "x");
    assert_eq!(run_line(&mut shell, "undo 2>/dev/null"), 1);
    assert!(work.join("a/b/file").exists());
    done(&work);
}

#[test]
fn modes_and_copies_go_back() {
    let (mut shell, work, _root) = shell("chmod");
    let file = work.join("run.sh");
    write(&file, "old");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    run_line(&mut shell, "chmod +x run.sh");
    assert_eq!(mode(&file), 0o755);
    assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    assert_eq!(mode(&file), 0o644);
    run_line(&mut shell, "chmod -r run.sh");
    run_line(&mut shell, "undo >/dev/null");
    assert_eq!(mode(&file), 0o644);

    write(&work.join("new"), "new");
    run_line(&mut shell, "cp new run.sh");
    assert_eq!(read(&file), "new");
    run_line(&mut shell, "undo >/dev/null");
    assert_eq!(read(&file), "old");
    run_line(&mut shell, "cp new fresh");
    run_line(&mut shell, "undo >/dev/null");
    assert!(!work.join("fresh").exists());
    done(&work);
}

#[test]
fn unknown_options_and_failed_commands_are_left_out() {
    let (mut shell, work, _root) = shell("skip");
    write(&work.join("a"), "a");
    std::fs::create_dir_all(work.join("d")).unwrap();
    run_line(&mut shell, "mv -t d a");
    run_line(&mut shell, "rm missing 2>/dev/null");
    run_line(&mut shell, "chmod -R 700 d");
    assert_eq!(out(&mut shell, "undo list"), "");
    run_line(&mut shell, "mkdir x; mv d y");
    let list = out(&mut shell, "undo list");
    let lines: Vec<&str> = list.lines().collect();
    assert_eq!(lines.len(), 2, "{list}");
    assert!(lines[0].ends_with("mv d y") && lines[1].ends_with("mkdir x"));
    assert!(lines[0].contains("work"));
    done(&work);
}

fn out(shell: &mut Shell, source: &str) -> String {
    capture(shell, source).unwrap()
}

#[test]
fn bak_keeps_a_dated_copy_and_puts_it_back() {
    let (mut shell, work, _root) = shell("bak");
    let file = work.join("app.conf");
    write(&file, "good");
    let copy = out(&mut shell, "bak app.conf");
    let copy = PathBuf::from(copy.trim());
    let name = copy.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("app.conf.") && name.ends_with(".bak"),
        "{name}"
    );
    assert_eq!(read(&copy), "good");
    write(&file, "broken");
    assert_eq!(run_line(&mut shell, "bak -r app.conf >/dev/null"), 0);
    assert_eq!(read(&file), "good");
    // `undo` takes the restore back.
    assert_eq!(run_line(&mut shell, "undo >/dev/null"), 0);
    assert_eq!(read(&file), "broken");
    assert_eq!(run_line(&mut shell, "bak -r nothing 2>/dev/null"), 1);
    assert_ne!(run_line(&mut shell, "bak 2>/dev/null"), 0);
    done(&work);
}

#[test]
fn options_and_sizes_parse() {
    let args: Vec<String> = ["chmod", "-x", "-v", "f"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let parsed = parse(&args, &CHMOD).unwrap();
    assert_eq!(parsed.operands, ["-x", "f"]);
    let args: Vec<String> = ["mkdir", "-pm", "700", "--", "-a"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let parsed = parse(&args, &MKDIR).unwrap();
    assert_eq!(parsed.operands, ["-a"]);
    assert!(parsed.flags.contains(&'p'));
    let args: Vec<String> = ["mv", "-b", "a", "b"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert!(parse(&args, &MV).is_none());
    let size = |text: &str| size_setting(&toml::Value::String(text.to_owned()));
    assert_eq!(size("500MB"), Some(500_000_000));
    assert_eq!(size("1 GiB"), Some(1 << 30));
    assert_eq!(size("lots"), None);
    assert_eq!(size_setting(&toml::Value::Integer(10)), Some(10));
}
