use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::*;
use crate::exec::{capture, run_line};
use crate::shell::Vars;

/// A shell in a folder of its own whose `PATH` holds only `programs`,
/// each a script that writes its arguments into the archive it is given.
fn shell(name: &str, programs: &[&str]) -> (Shell, PathBuf, hzksh_testdir::TempDir) {
    let root = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-pack-{name}-{}", std::process::id())),
    );
    let _ = std::fs::remove_dir_all(&root);
    let work = root.join("work");
    let bin = root.join("bin");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    for program in programs {
        let script = bin.join(program);
        // The archive is the argument after the flags: the first that
        // does not start with `-` (and `a` for 7z).
        let body = format!(
            "#!/bin/sh\nfor arg; do case $arg in -*|a) ;; *) out=$arg; break;; esac; done\necho \"{program} $*\" > \"$out\"\n"
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut shell = Shell::new(Vars::from_env(), work.clone());
    crate::builtins::install(&mut shell);
    shell.vars.set("PATH", &bin.to_string_lossy());
    (shell, work, root)
}

fn done(work: &Path) {
    let _ = std::fs::remove_dir_all(work.parent().unwrap());
}

#[test]
fn checksum_verdicts_take_the_theme_colors() {
    let plain = Colors::default();
    assert_eq!(verdict_line("f", "matches", true, &plain), "f: matches");
    assert_eq!(verdict_line("f", "differs", false, &plain), "f: differs");
    let colors = Colors::fallback();
    let good = verdict_line("f", "matches", true, &colors);
    let mark_color = format!("\x1b[{}m", colors.sgr(Role::Ok));
    assert!(good.starts_with(&mark_color), "{good:?}");
    assert!(good.ends_with("\x1b[0m f: matches"), "{good:?}");
    let bad = verdict_line("f", "differs", false, &colors);
    assert!(bad.starts_with(&format!("\x1b[{}m", colors.sgr(Role::Error))));
    assert!(bad.ends_with(" f: differs\x1b[0m"), "{bad:?}");
}

#[test]
fn pack_runs_the_program_for_the_extension() {
    let (mut shell, work, _root) = shell("formats", &["tar", "gzip", "zstd", "zip"]);
    std::fs::create_dir_all(work.join("src")).unwrap();
    assert_eq!(run_line(&mut shell, "pack out.tar.gz src >/dev/null"), 0);
    let made = std::fs::read_to_string(work.join("out.tar.gz")).unwrap();
    assert_eq!(made, "tar -czf out.tar.gz src\n");
    assert_eq!(run_line(&mut shell, "pack out.tar.zst src >/dev/null"), 0);
    let made = std::fs::read_to_string(work.join("out.tar.zst")).unwrap();
    assert_eq!(made, "tar --zstd -cf out.tar.zst src\n");
    assert_eq!(run_line(&mut shell, "pack all.zip src >/dev/null"), 0);
    let made = std::fs::read_to_string(work.join("all.zip")).unwrap();
    assert_eq!(made, "zip -q -r -y all.zip src\n");
    // Not over a file that is there, nor from one that is not.
    assert_eq!(run_line(&mut shell, "pack all.zip src 2>/dev/null"), 1);
    assert_eq!(run_line(&mut shell, "pack new.zip nothing 2>/dev/null"), 1);
    assert_eq!(run_line(&mut shell, "pack out.rar src 2>/dev/null"), 2);
    done(&work);
}

#[test]
fn pack_names_the_programs_missing() {
    let (mut shell, work, _root) = shell("missing", &["tar"]);
    std::fs::create_dir_all(work.join("src")).unwrap();
    let said = capture(&mut shell, "pack out.tar.xz src 2>&1; echo $?").unwrap();
    assert!(said.contains("xz") && said.ends_with("127\n"), "{said}");
    let said = capture(&mut shell, "pack out.7z src 2>&1").unwrap();
    assert!(said.contains("7z or 7zz or 7za"), "{said}");
    assert!(!work.join("out.tar.xz").exists());
    done(&work);
}

#[test]
fn checksum_compares_with_a_sum_given_or_listed() {
    let (mut shell, work, _root) = shell("sums", &[]);
    std::fs::write(work.join("file.iso"), "abc").unwrap();
    let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    assert_eq!(
        capture(&mut shell, "checksum file.iso").unwrap(),
        format!("{sha}  file.iso\n")
    );
    assert_eq!(
        run_line(&mut shell, &format!("checksum file.iso {sha} >/dev/null")),
        0
    );
    let wrong = "0".repeat(64);
    assert_eq!(
        run_line(
            &mut shell,
            &format!("checksum file.iso {wrong} >/dev/null 2>&1")
        ),
        1
    );
    // The length of the sum picks the algorithm.
    assert_eq!(
        run_line(
            &mut shell,
            "checksum file.iso 900150983cd24fb0d6963f7d28e17f72 >/dev/null"
        ),
        0
    );
    assert!(
        capture(&mut shell, "checksum -a sha1 file.iso")
            .unwrap()
            .starts_with("a9993e364706816aba3e25717850c26c9cd0d89d")
    );
    std::fs::write(
        work.join("SHA256SUMS"),
        format!("{sha} *file.iso\n{wrong}  other\n"),
    )
    .unwrap();
    let said = capture(&mut shell, "checksum file.iso").unwrap();
    assert!(
        said.lines().count() == 2 && said.contains("SHA256SUMS"),
        "{said}"
    );
    std::fs::write(work.join("other"), "x").unwrap();
    assert_eq!(run_line(&mut shell, "checksum other >/dev/null 2>&1"), 1);
    assert_eq!(run_line(&mut shell, "checksum missing 2>/dev/null"), 1);
    done(&work);
}

#[test]
fn uuids_and_passwords_are_random_and_well_formed() {
    let (mut shell, work, _root) = shell("random", &[]);
    let ids = capture(&mut shell, "uuid -n 2").unwrap();
    let ids: Vec<&str> = ids.lines().collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
    for id in &ids {
        let parts: Vec<usize> = id.split('-').map(str::len).collect();
        assert_eq!(parts, [8, 4, 4, 4, 12]);
        assert_eq!(&id[14..15], "4");
        assert!("89ab".contains(&id[19..20]));
    }
    let password = capture(&mut shell, "genpass").unwrap();
    assert_eq!(password.trim_end().chars().count(), 24);
    assert!(
        password
            .trim_end()
            .bytes()
            .all(|byte| CHARACTERS.contains(&byte))
    );
    assert_eq!(
        capture(&mut shell, "genpass -n 40")
            .unwrap()
            .trim_end()
            .len(),
        40
    );
    let words = capture(&mut shell, "genpass --words -n 4").unwrap();
    let words: Vec<&str> = words.trim_end().split('-').collect();
    assert_eq!(words.len(), 4);
    assert!(words.iter().all(|word| word.len() == 6));
    assert_ne!(run_line(&mut shell, "genpass -n 0 2>/dev/null"), 0);
    done(&work);
}
