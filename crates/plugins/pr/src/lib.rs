//! Pull and merge requests from the command line, through `gh` (GitHub) or
//! `glab` (GitLab), whichever the repository's `origin` points to.
//!
//! - `gpr` lists the open ones with the state of their CI and the diff
//!   beside the list; Enter checks one out, Alt+O opens it in the browser.
//!   `gpr NUMBER` checks it out; outside a terminal `gpr` prints the list.
//! - The `pr` prompt segment (add it to `left` or `right`) shows the number
//!   and state of the current branch's one: open, approved, CI failing,
//!   draft, merged. It is asked in the background, at most every five
//!   minutes, and kept in `$XDG_CACHE_HOME/hzksh/pr`. Without `gh` or
//!   `glab`, or when they are not logged in, it does not show.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use hzksh_api::ui::tr;
use hzksh_api::{
    Command, Io, Pick, PickAction, PickActionKey, PickItem, Plugin, PluginConfig, PluginError,
    PromptCtx, Registry, Segment, SegmentOut, Shell, Side, find_program,
};
use hzksh_seg_common::{env, home, output_within};
use serde_json::Value;

/// How long the segment's answer is kept.
const KEEP: Duration = Duration::from_secs(300);
/// How long `gh` or `glab` may take in the background.
const ASK_LIMIT: Duration = Duration::from_secs(20);
/// The most diff lines shown beside the list.
const DIFF_LINES: usize = 400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
}

impl Forge {
    fn program(self) -> &'static str {
        match self {
            Forge::GitHub => "gh",
            Forge::GitLab => "glab",
        }
    }
    fn noun(self) -> &'static str {
        match self {
            Forge::GitHub => "pr",
            Forge::GitLab => "mr",
        }
    }
}

/// GitLab for an `origin` on a GitLab host when `glab` is there, else
/// GitHub when `gh` is, else GitLab when only `glab` is.
pub fn forge_for(origin: Option<&str>, has: &dyn Fn(&str) -> bool) -> Option<Forge> {
    let gitlab = origin.is_some_and(|url| url.to_ascii_lowercase().contains("gitlab"));
    match (gitlab && has("glab"), has("gh"), has("glab")) {
        (true, _, _) => Some(Forge::GitLab),
        (false, true, _) => Some(Forge::GitHub),
        (false, false, true) => Some(Forge::GitLab),
        _ => None,
    }
}

/// The git directory of the repository at `root`: `.git`, or where a
/// `.git` file (a worktree, a submodule) points.
pub fn git_dir(root: &Path) -> Option<PathBuf> {
    let dot = root.join(".git");
    if dot.is_dir() {
        return Some(dot);
    }
    let text = std::fs::read_to_string(&dot).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    Some(root.join(target))
}

/// The branch HEAD is on; `None` when detached.
pub fn branch(git_dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    head.trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned)
}

/// The url of `origin`, from the repository's config (a worktree's is in
/// the main git directory).
pub fn origin_url(git_dir: &Path) -> Option<String> {
    let common = std::fs::read_to_string(git_dir.join("commondir"))
        .map(|dir| git_dir.join(dir.trim()))
        .unwrap_or_else(|_| git_dir.to_path_buf());
    let config = std::fs::read_to_string(common.join("config")).ok()?;
    let mut in_origin = false;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_origin = line.replace(' ', "") == "[remote\"origin\"]";
            continue;
        }
        if let Some((key, value)) = line.split_once('=')
            && in_origin
            && key.trim() == "url"
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// How a request's checks are going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ci {
    Unknown,
    Passing,
    Running,
    Failing,
}

impl Ci {
    fn label(self) -> &'static str {
        match self {
            Ci::Unknown => "",
            Ci::Passing => "CI passing",
            Ci::Running => "CI running",
            Ci::Failing => "CI failing",
        }
    }
}

/// GitHub's `statusCheckRollup`: check runs (`status`, `conclusion`) and
/// commit statuses (`state`).
pub fn github_ci(rollup: Option<&Value>) -> Ci {
    let Some(checks) = rollup.and_then(Value::as_array).filter(|c| !c.is_empty()) else {
        return Ci::Unknown;
    };
    let field = |check: &Value, name: &str| {
        check
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_uppercase()
    };
    let mut running = false;
    for check in checks {
        let (conclusion, status, state) = (
            field(check, "conclusion"),
            field(check, "status"),
            field(check, "state"),
        );
        let failed = matches!(
            conclusion.as_str(),
            "FAILURE" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        ) || matches!(state.as_str(), "FAILURE" | "ERROR");
        if failed {
            return Ci::Failing;
        }
        running |= (!status.is_empty() && status != "COMPLETED")
            || matches!(state.as_str(), "PENDING" | "EXPECTED");
    }
    match running {
        true => Ci::Running,
        false => Ci::Passing,
    }
}

/// GitLab's pipeline status.
pub fn gitlab_ci(pipeline: Option<&Value>) -> Ci {
    match pipeline
        .and_then(|p| p.get("status"))
        .and_then(Value::as_str)
    {
        Some("success") => Ci::Passing,
        Some("failed" | "canceled") => Ci::Failing,
        Some("running" | "pending" | "created" | "preparing" | "waiting_for_resource") => {
            Ci::Running
        }
        _ => Ci::Unknown,
    }
}

/// What the segment says of the branch's request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Open,
    Approved,
    Failing,
    Draft,
    Merged,
    Closed,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            State::Open => "open",
            State::Approved => "approved",
            State::Failing => "CI failing",
            State::Draft => "draft",
            State::Merged => "merged",
            State::Closed => "closed",
        }
    }
    fn from_word(word: &str) -> Option<State> {
        [
            State::Open,
            State::Approved,
            State::Failing,
            State::Draft,
            State::Merged,
            State::Closed,
        ]
        .into_iter()
        .find(|state| state.word() == word)
    }
    fn color(self) -> u8 {
        match self {
            State::Open => 39,
            State::Approved => 76,
            State::Failing => 196,
            State::Draft | State::Closed => 244,
            State::Merged => 170,
        }
    }
}

/// The number and state in `gh pr view --json` or `glab mr view -F json`.
pub fn branch_request(forge: Forge, json: &str) -> Option<(u64, State)> {
    let value: Value = serde_json::from_str(json).ok()?;
    let text = |name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let draft = value
        .get("isDraft")
        .or_else(|| value.get("draft"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (number, ci) = match forge {
        Forge::GitHub => (
            value.get("number")?.as_u64()?,
            github_ci(value.get("statusCheckRollup")),
        ),
        Forge::GitLab => (
            value.get("iid")?.as_u64()?,
            gitlab_ci(value.get("head_pipeline").or_else(|| value.get("pipeline"))),
        ),
    };
    let state = match text("state").as_str() {
        "merged" => State::Merged,
        "closed" => State::Closed,
        _ if ci == Ci::Failing => State::Failing,
        _ if draft => State::Draft,
        _ if text("reviewDecision") == "approved" => State::Approved,
        _ => State::Open,
    };
    Some((number, state))
}

/// The prompt segment.
pub struct PrSegment {
    /// Keys being asked now: one question per branch at a time.
    asking: Arc<Mutex<HashSet<String>>>,
}

impl PrSegment {
    pub fn new() -> PrSegment {
        PrSegment {
            asking: Arc::new(Mutex::new(HashSet::new())),
        }
    }
}

impl Default for PrSegment {
    fn default() -> Self {
        PrSegment::new()
    }
}

fn cache_file(ctx: &PromptCtx<'_>, root: &Path, branch: &str) -> Option<PathBuf> {
    let base = env(ctx, "XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".cache")))?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (root, branch).hash(&mut hasher);
    Some(base.join(format!("hzksh/pr/{:016x}", hasher.finish())))
}

fn fresh(file: &Path) -> bool {
    std::fs::metadata(file)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age < KEEP)
}

/// `"42 approved"`, or empty when the branch has none (or it could not be
/// asked): the next question waits until the answer is old.
fn write_answer(file: &Path, answer: Option<(u64, State)>) {
    let text = answer
        .map(|(number, state)| format!("{number} {}", state.word()))
        .unwrap_or_default();
    let Some(dir) = file.parent() else {
        return;
    };
    let staged = file.with_extension(format!("tmp-{}", std::process::id()));
    let written = std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&staged, text))
        .and_then(|()| std::fs::rename(&staged, file));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
}

fn read_answer(file: &Path) -> Option<(u64, State)> {
    let text = std::fs::read_to_string(file).ok()?;
    let (number, word) = text.trim().split_once(' ')?;
    Some((number.parse().ok()?, State::from_word(word)?))
}

/// The question for the current branch's request.
fn view_args(forge: Forge) -> &'static [&'static str] {
    match forge {
        Forge::GitHub => &[
            "pr",
            "view",
            "--json",
            "number,state,isDraft,reviewDecision,statusCheckRollup",
        ],
        Forge::GitLab => &["mr", "view", "-F", "json"],
    }
}

impl Segment for PrSegment {
    fn name(&self) -> &'static str {
        "pr"
    }
    fn side(&self) -> Side {
        Side::Left
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ctx.dir.find_up(".git").is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(root) = ctx.dir.find_up(".git") else {
            return Ok(None);
        };
        let Some(git) = git_dir(root) else {
            return Ok(None);
        };
        let Some(branch) = branch(&git) else {
            return Ok(None);
        };
        let Some(file) = cache_file(ctx, root, &branch) else {
            return Ok(None);
        };
        if !fresh(&file) {
            let path = env(ctx, "PATH").unwrap_or_default();
            let found = |name: &str| find_program(&path, name);
            let forge = forge_for(origin_url(&git).as_deref(), &|name| found(name).is_some());
            if let Some((forge, program)) = forge.and_then(|f| Some((f, found(f.program())?))) {
                let key = file.to_string_lossy().into_owned();
                let first = self
                    .asking
                    .lock()
                    .is_ok_and(|mut asking| asking.insert(key.clone()));
                if first {
                    let vars: Vec<(String, String)> = ["PATH", "HOME", "XDG_CONFIG_HOME"]
                        .iter()
                        .filter_map(|name| Some(((*name).to_owned(), env(ctx, name)?)))
                        .collect();
                    let (root, asking) = (root.to_path_buf(), Arc::clone(&self.asking));
                    let file = file.clone();
                    std::thread::spawn(move || {
                        let mut command = std::process::Command::new(program);
                        command
                            .args(view_args(forge))
                            .current_dir(&root)
                            .envs(vars)
                            .env("GH_PROMPT_DISABLED", "1")
                            .env("NO_COLOR", "1");
                        let answer = output_within(&mut command, ASK_LIMIT)
                            .filter(|out| out.status.success())
                            .and_then(|out| {
                                branch_request(forge, &String::from_utf8_lossy(&out.stdout))
                            });
                        write_answer(&file, answer);
                        if let Ok(mut asking) = asking.lock() {
                            asking.remove(&key);
                        }
                    });
                }
            }
        }
        Ok(read_answer(&file).map(|(number, state)| {
            let text = match state {
                State::Open => format!("#{number}"),
                _ => format!("#{number} {}", tr(state.word())),
            };
            SegmentOut::new(text, state.color()).icon("\u{f407}")
        }))
    }
}

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

/// `program args` in the shell's folder and environment: its stdout, or
/// what it said on stderr.
fn output(shell: &dyn Shell, program: &str, args: &[&str]) -> Result<String, String> {
    let ran = std::process::Command::new(program)
        .args(args)
        .current_dir(shell.cwd())
        .env_clear()
        .envs(shell.env())
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !ran.status.success() {
        let said = String::from_utf8_lossy(&ran.stderr).trim().to_owned();
        return Err(match said.is_empty() {
            true => format!("{program} {} failed", args.join(" ")),
            false => said,
        });
    }
    Ok(String::from_utf8_lossy(&ran.stdout).into_owned())
}

/// One open request in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub number: u64,
    pub title: String,
    pub branch: String,
    pub author: String,
    pub ci: Ci,
    pub draft: bool,
}

/// `gh pr list --json ...` or `glab mr list -F json`.
pub fn requests(forge: Forge, json: &str) -> Vec<Request> {
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let text = |value: &Value, name: &str| {
        value
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    list.iter()
        .filter_map(|item| {
            let (number, branch, author, ci) = match forge {
                Forge::GitHub => (
                    item.get("number")?.as_u64()?,
                    text(item, "headRefName"),
                    item.get("author")
                        .map(|a| text(a, "login"))
                        .unwrap_or_default(),
                    github_ci(item.get("statusCheckRollup")),
                ),
                Forge::GitLab => (
                    item.get("iid")?.as_u64()?,
                    text(item, "source_branch"),
                    item.get("author")
                        .map(|a| text(a, "username"))
                        .unwrap_or_default(),
                    gitlab_ci(item.get("head_pipeline").or_else(|| item.get("pipeline"))),
                ),
            };
            Some(Request {
                number,
                title: text(item, "title"),
                branch,
                author,
                ci,
                draft: item
                    .get("isDraft")
                    .or_else(|| item.get("draft"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
        })
        .collect()
}

fn list_args(forge: Forge) -> &'static [&'static str] {
    match forge {
        Forge::GitHub => &[
            "pr",
            "list",
            "--limit",
            "100",
            "--json",
            "number,title,headRefName,author,isDraft,statusCheckRollup",
        ],
        Forge::GitLab => &["mr", "list", "-F", "json"],
    }
}

/// The repository folder at or above the shell's.
fn repo_root(shell: &dyn Shell) -> Option<PathBuf> {
    shell
        .cwd()
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// The number at the start of a list value: `#12 Fix it` is 12.
fn number_of(value: &str) -> Option<u64> {
    value
        .strip_prefix('#')?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

pub struct Gpr;

impl Command for Gpr {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let fail = |io: &mut Io<'_>, text: &str| -> Result<i32, PluginError> {
            writeln!(io.stderr, "gpr: {}", tr(text)).map_err(io_error)?;
            Ok(1)
        };
        let Some(root) = repo_root(&*shell) else {
            return fail(io, "not inside a git repository");
        };
        let path = shell.var("PATH").unwrap_or_default();
        let origin = git_dir(&root).and_then(|git| origin_url(&git));
        let Some(forge) = forge_for(origin.as_deref(), &|name| {
            find_program(&path, name).is_some()
        }) else {
            return fail(
                io,
                "needs gh for GitHub or glab for GitLab, installed and logged in",
            );
        };
        let (program, noun) = (forge.program(), forge.noun());
        if let Some(number) = args.get(1) {
            let Some(number) = number.trim_start_matches('#').parse::<u64>().ok() else {
                return fail(io, "usage: gpr [NUMBER]");
            };
            return Ok(shell.run(&format!("{program} {noun} checkout {number}")));
        }
        let listing = match output(&*shell, program, list_args(forge)) {
            Ok(listing) => listing,
            Err(error) => return fail(io, &error),
        };
        let found = requests(forge, &listing);
        let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
        if !interactive {
            for request in &found {
                writeln!(
                    io.stdout,
                    "#{}\t{}\t{}\t{}",
                    request.number,
                    request.ci.label(),
                    request.branch,
                    request.title
                )
                .map_err(io_error)?;
            }
            return Ok(0);
        }
        if found.is_empty() {
            return fail(io, "no open pull requests");
        }
        let items = found
            .iter()
            .map(|request| {
                let mut detail = vec![request.branch.clone()];
                if !request.author.is_empty() {
                    detail.push(request.author.clone());
                }
                if request.draft {
                    detail.push(tr("draft"));
                }
                if request.ci != Ci::Unknown {
                    detail.push(tr(request.ci.label()));
                }
                PickItem {
                    value: format!("#{} {}", request.number, request.title),
                    detail: detail.join(" · "),
                    tags: 0,
                }
            })
            .collect();
        let pick = Pick {
            title: tr("pull request"),
            items,
            ..Pick::default()
        };
        let env = shell.env();
        let cwd = shell.cwd().to_path_buf();
        let preview = |value: &str| -> Vec<String> {
            let Some(number) = number_of(value) else {
                return Vec::new();
            };
            let ran = std::process::Command::new(program)
                .args([noun, "diff", &number.to_string()])
                .current_dir(&cwd)
                .env_clear()
                .envs(env.iter().cloned())
                .env("NO_COLOR", "1")
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            ran.map(|ran| {
                String::from_utf8_lossy(&ran.stdout)
                    .lines()
                    .take(DIFF_LINES)
                    .map(|line| line.replace('\t', "    "))
                    .collect()
            })
            .unwrap_or_default()
        };
        let actions = [PickAction::new(PickActionKey::Alt('o'), tr("browser"))];
        let Some(chosen) = shell.pick_with_actions(pick, Some(&preview), &actions) else {
            return Ok(1);
        };
        let Some(number) = chosen.values.first().and_then(|value| number_of(value)) else {
            return Ok(1);
        };
        Ok(match chosen.action {
            Some(_) => shell.run(&format!("{program} {noun} view {number} --web")),
            None => shell.run(&format!("{program} {noun} checkout {number}")),
        })
    }
}

pub struct PullRequests;

impl Plugin for PullRequests {
    fn name(&self) -> &'static str {
        "pr"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("gpr", Gpr);
        registry.segment(PrSegment::new());
        Ok(())
    }
}

#[cfg(test)]
mod tests;
