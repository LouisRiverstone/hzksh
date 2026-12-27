use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;

use hzksh_api::DirCtx;
use hzksh_api::testing::FakeShell;
use hzksh_seg_common::testing::{render_in, temp};

use super::*;

/// A repository on branch `feat` whose origin is `url`.
fn repo(name: &str, url: &str) -> hzksh_seg_common::testing::TempDir {
    let root = temp(name);
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git/HEAD"), "ref: refs/heads/feat\n").unwrap();
    std::fs::write(
        root.join(".git/config"),
        format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {url}\n"),
    )
    .unwrap();
    root
}

/// An executable `name` in `dir` running `body`.
fn fake(dir: &Path, name: &str, body: &str) {
    let file = dir.join(name);
    std::fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_forge_follows_the_origin_and_what_is_installed() {
    let both = |_: &str| true;
    let gh_only = |name: &str| name == "gh";
    assert_eq!(
        forge_for(Some("git@gitlab.com:a/b.git"), &both),
        Some(Forge::GitLab)
    );
    assert_eq!(
        forge_for(Some("https://github.com/a/b"), &both),
        Some(Forge::GitHub)
    );
    assert_eq!(
        forge_for(Some("git@gitlab.com:a/b.git"), &gh_only),
        Some(Forge::GitHub)
    );
    assert_eq!(forge_for(None, &|name| name == "glab"), Some(Forge::GitLab));
    assert_eq!(forge_for(None, &|_| false), None);
    let root = repo("pr-origin", "git@github.com:a/b.git");
    let git = git_dir(&root).unwrap();
    assert_eq!(branch(&git).as_deref(), Some("feat"));
    assert_eq!(origin_url(&git).as_deref(), Some("git@github.com:a/b.git"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn checks_and_states_are_read() {
    let rollup = |json: &str| github_ci(Some(&serde_json::from_str(json).unwrap()));
    assert_eq!(
        rollup(r#"[{"status":"COMPLETED","conclusion":"SUCCESS"},{"state":"SUCCESS"}]"#),
        Ci::Passing
    );
    assert_eq!(
        rollup(r#"[{"status":"IN_PROGRESS","conclusion":""},{"state":"SUCCESS"}]"#),
        Ci::Running
    );
    assert_eq!(
        rollup(r#"[{"status":"IN_PROGRESS"},{"status":"COMPLETED","conclusion":"FAILURE"}]"#),
        Ci::Failing
    );
    assert_eq!(rollup("[]"), Ci::Unknown);
    let gh = |json: &str| branch_request(Forge::GitHub, json);
    assert_eq!(
        gh(
            r#"{"number":7,"state":"OPEN","isDraft":false,"reviewDecision":"APPROVED","statusCheckRollup":[]}"#
        ),
        Some((7, State::Approved))
    );
    assert_eq!(
        gh(
            r#"{"number":7,"state":"OPEN","reviewDecision":"APPROVED","statusCheckRollup":[{"state":"ERROR"}]}"#
        ),
        Some((7, State::Failing))
    );
    assert_eq!(
        gh(r#"{"number":7,"state":"MERGED"}"#),
        Some((7, State::Merged))
    );
    assert_eq!(
        gh(r#"{"number":7,"state":"OPEN","isDraft":true}"#),
        Some((7, State::Draft))
    );
    assert_eq!(gh("no pull requests found"), None);
    assert_eq!(
        branch_request(
            Forge::GitLab,
            r#"{"iid":3,"state":"opened","head_pipeline":{"status":"failed"}}"#
        ),
        Some((3, State::Failing))
    );
    let list = requests(
        Forge::GitHub,
        r#"[{"number":12,"title":"Fix","headRefName":"fix","author":{"login":"ana"},"isDraft":false,"statusCheckRollup":[{"status":"COMPLETED","conclusion":"SUCCESS"}]}]"#,
    );
    assert_eq!(list[0].number, 12);
    assert_eq!((list[0].author.as_str(), list[0].ci), ("ana", Ci::Passing));
    assert_eq!(number_of("#12 Fix it"), Some(12));
    assert_eq!(number_of("12"), None);
}

#[test]
fn the_segment_asks_in_the_background_and_keeps_the_answer() {
    let root = repo("pr-segment", "https://github.com/a/b");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = root.join("calls");
    fake(
        &bin,
        "gh",
        &format!(
            "echo \"$*\" >> {}\necho '{{\"number\":42,\"state\":\"OPEN\",\"reviewDecision\":\"APPROVED\",\"statusCheckRollup\":[]}}'",
            calls.display()
        ),
    );
    let dir = DirCtx {
        levels: vec![(root.to_path_buf(), HashSet::from([".git".into()]))],
    };
    let segment = PrSegment::new();
    let (path, cache) = (bin.display().to_string(), root.join("cache"));
    let cache = cache.display().to_string();
    let vars = [("PATH", path.as_str()), ("XDG_CACHE_HOME", cache.as_str())];
    // The first prompt does not wait for it.
    assert_eq!(render_in(&segment, &dir, &vars), None);
    while !segment.asking.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        render_in(&segment, &dir, &vars).as_deref(),
        Some("#42 approved")
    );
    // Kept: asked once.
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn without_a_login_the_segment_hides() {
    let root = repo("pr-nologin", "https://github.com/a/b");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake(
        &bin,
        "gh",
        "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\nexit 4",
    );
    let dir = DirCtx {
        levels: vec![(root.to_path_buf(), HashSet::from([".git".into()]))],
    };
    let segment = PrSegment::new();
    let (path, cache) = (bin.display().to_string(), root.join("cache"));
    let cache = cache.display().to_string();
    let vars = [("PATH", path.as_str()), ("XDG_CACHE_HOME", cache.as_str())];
    render_in(&segment, &dir, &vars);
    while !segment.asking.lock().unwrap().is_empty() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(render_in(&segment, &dir, &vars), None);
    // No gh at all: nothing is asked, nothing shows.
    let empty = [("PATH", "/nonexistent"), ("XDG_CACHE_HOME", cache.as_str())];
    std::fs::remove_dir_all(root.join("cache")).unwrap();
    assert_eq!(render_in(&segment, &dir, &empty), None);
    assert!(segment.asking.lock().unwrap().is_empty());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn gpr_prints_the_list_outside_a_terminal() {
    let root = repo("pr-gpr", "git@gitlab.example.com:a/b.git");
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    fake(
        &bin,
        "glab",
        r#"echo '[{"iid":5,"title":"Add it","source_branch":"add","author":{"username":"bo"},"draft":false}]'"#,
    );
    let path = format!("{}:/usr/bin:/bin", bin.display());
    let mut shell = FakeShell::new(&root, &[("PATH", path.as_str())]);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut io = Io {
        stdin: &mut std::io::empty(),
        stdout: &mut stdout,
        stderr: &mut stderr,
        color: false,
    };
    let status = Gpr.run(&["gpr".into()], &mut io, &mut shell).unwrap();
    assert_eq!(status, 0, "{}", String::from_utf8_lossy(&stderr));
    assert_eq!(String::from_utf8(stdout).unwrap(), "#5\t\tadd\tAdd it\n");
    let mut shell = FakeShell::new(&root, &[("PATH", "/nonexistent")]);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let mut io = Io {
        stdin: &mut std::io::empty(),
        stdout: &mut stdout,
        stderr: &mut stderr,
        color: false,
    };
    assert_eq!(Gpr.run(&["gpr".into()], &mut io, &mut shell).unwrap(), 1);
    assert!(String::from_utf8(stderr).unwrap().contains("needs gh"));
    std::fs::remove_dir_all(root).unwrap();
}
