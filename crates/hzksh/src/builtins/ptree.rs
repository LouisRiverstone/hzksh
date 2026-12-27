//! `ptree [NAME|PID]`: the processes as a tree, with CPU and memory, read
//! from `/proc` by the reader `sysinfo` uses. In a terminal it opens in the
//! picker: Enter prints the pid, Del stops the process or its whole branch
//! (TERM, then KILL) after asking. PID 1, this shell and the processes the
//! shell runs under are never stopped.

use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;
use crate::sysread::{Root, Task};
use hzksh_api::{PickAction, PickActionKey};

const USAGE: &str = "usage: ptree [NAME|PID]";
/// How long a process has after TERM before it gets KILL.
const GRACE: Duration = Duration::from_secs(3);
/// The kernel's thread parent: its children are hidden unless asked for.
const KTHREADD: u32 = 2;

/// One line of the tree.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub task: Task,
    /// The lines drawn before the name: `│  ├─ `.
    pub prefix: String,
}

/// The processes by pid, and each one's children in pid order.
struct Family<'a> {
    by_pid: HashMap<u32, &'a Task>,
    children: HashMap<u32, Vec<u32>>,
}

impl<'a> Family<'a> {
    fn new(tasks: &'a [Task]) -> Self {
        let by_pid: HashMap<u32, &Task> = tasks.iter().map(|task| (task.pid, task)).collect();
        let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
        for task in tasks {
            if task.ppid != task.pid && by_pid.contains_key(&task.ppid) {
                children.entry(task.ppid).or_default().push(task.pid);
            }
        }
        for list in children.values_mut() {
            list.sort_unstable();
        }
        Family { by_pid, children }
    }

    /// `pid`'s descendants, the deepest first, so a parent is stopped last.
    fn descendants(&self, pid: u32) -> Vec<u32> {
        let mut found = Vec::new();
        for child in self.children.get(&pid).into_iter().flatten() {
            found.extend(self.descendants(*child));
            found.push(*child);
        }
        found
    }

    /// Whether `pid` is `of` or one of the processes above it.
    fn holds(&self, pid: u32, of: u32) -> bool {
        let mut at = of;
        for _ in 0..self.by_pid.len() + 1 {
            if at == pid {
                return true;
            }
            match self.by_pid.get(&at) {
                Some(task) if task.ppid != at => at = task.ppid,
                _ => return false,
            }
        }
        false
    }

    fn draw(&self, pid: u32, lead: &str, branch: &str, rows: &mut Vec<Row>) {
        let Some(task) = self.by_pid.get(&pid) else {
            return;
        };
        rows.push(Row {
            task: (*task).clone(),
            prefix: format!("{lead}{branch}"),
        });
        let below = match branch {
            "" => lead.to_owned(),
            "├─ " => format!("{lead}│  "),
            _ => format!("{lead}   "),
        };
        let children = self.children.get(&pid).cloned().unwrap_or_default();
        for (at, child) in children.iter().enumerate() {
            let mark = if at + 1 == children.len() {
                "└─ "
            } else {
                "├─ "
            };
            self.draw(*child, &below, mark, rows);
        }
    }
}

/// The tree of `tasks`: the whole system without kernel threads, the
/// branch of a pid, or the branches of the processes whose name or
/// command line holds `want` (any case), `me` left out of the matches: its
/// own command line holds the name. `None` when nothing matches.
pub fn rows(tasks: &[Task], want: Option<&str>, me: u32) -> Option<Vec<Row>> {
    let family = Family::new(tasks);
    let tops: Vec<u32> = match want {
        None => tasks
            .iter()
            .filter(|task| !family.by_pid.contains_key(&task.ppid) || task.ppid == task.pid)
            .filter(|task| !(task.pid == KTHREADD && task.name == "kthreadd"))
            .map(|task| task.pid)
            .collect(),
        Some(pid) if pid.parse::<u32>().is_ok() => {
            let pid = pid.parse().ok()?;
            family.by_pid.contains_key(&pid).then(|| vec![pid])?
        }
        Some(name) => {
            let name = name.to_lowercase();
            let matches = |task: &Task| {
                task.name.to_lowercase().contains(&name)
                    || task.command.to_lowercase().contains(&name)
            };
            let hits: Vec<u32> = tasks
                .iter()
                .filter(|task| task.pid != me && matches(task))
                .map(|task| task.pid)
                .collect();
            // A match inside another one's branch is drawn there.
            hits.iter()
                .copied()
                .filter(|pid| {
                    let parent = family.by_pid[pid].ppid;
                    !hits
                        .iter()
                        .any(|other| *other != *pid && family.holds(*other, parent))
                })
                .collect()
        }
    };
    if tops.is_empty() {
        return None;
    }
    let mut found = Vec::new();
    for pid in tops {
        family.draw(pid, "", "", &mut found);
    }
    Some(found)
}

/// Why `pid` may not be stopped from here: PID 1, this shell, or a
/// process the shell runs under (stopping it closes the shell).
pub fn refusal(tasks: &[Task], pid: u32, shell: u32) -> Option<String> {
    if pid == 1 {
        return Some(
            tr("ptree: PID 1 is never stopped: the whole system runs under it").into_owned(),
        );
    }
    if pid == shell {
        return Some(tr("ptree: that is this shell").into_owned());
    }
    if Family::new(tasks).holds(pid, shell) {
        return Some(
            tr(&format!(
                "ptree: this shell runs under {pid}; stopping it would close the shell"
            ))
            .into_owned(),
        );
    }
    None
}

/// What stopping `pid` stops: the process alone, or its branch, the
/// deepest first.
pub fn targets(tasks: &[Task], pid: u32, branch: bool) -> Vec<u32> {
    let mut found = match branch {
        true => Family::new(tasks).descendants(pid),
        false => Vec::new(),
    };
    found.push(pid);
    found
}

fn gone(root: &Root, pid: u32) -> bool {
    root.process(pid).is_none_or(|task| task.state == 'Z')
}

/// Sends TERM to each of `pids`, waits up to `grace` for them to end and
/// sends KILL to the ones still there. Returns the ones that could not be
/// signalled, with why.
pub fn stop(root: &Root, pids: &[u32], grace: Duration) -> Vec<(u32, String)> {
    use nix::sys::signal::{Signal, kill};
    let signal = |pid: u32, signal: Signal| {
        let target = nix::unistd::Pid::from_raw(i32::try_from(pid).unwrap_or(0));
        match kill(target, signal) {
            Ok(()) | Err(nix::errno::Errno::ESRCH) => None,
            Err(errno) => Some((pid, errno.desc().to_owned())),
        }
    };
    let mut failed: Vec<(u32, String)> = pids
        .iter()
        .filter(|pid| **pid > 1)
        .filter_map(|pid| signal(*pid, Signal::SIGTERM))
        .collect();
    let deadline = Instant::now() + grace;
    let waiting = |failed: &[(u32, String)]| -> Vec<u32> {
        pids.iter()
            .copied()
            .filter(|pid| *pid > 1 && !failed.iter().any(|(bad, _)| bad == pid))
            .filter(|pid| !gone(root, *pid))
            .collect()
    };
    while !waiting(&failed).is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    for pid in waiting(&failed) {
        failed.extend(signal(pid, Signal::SIGKILL));
    }
    failed
}

fn detail(task: &Task, shell: u32) -> String {
    let mut line = format!(
        "{:.1}%  {}",
        task.cpu,
        crate::procs::human_bytes(task.memory)
    );
    if task.pid == shell {
        line.push_str("  ");
        line.push_str(&tr("(this shell)"));
    }
    line
}

fn print(rows: &[Row], io: &mut StdIo) -> Result<(), ShellError> {
    for row in rows {
        writeln!(
            io.stdout,
            "{:>7} {:>5.1}% {:>7}  {}{}",
            row.task.pid,
            row.task.cpu,
            crate::procs::human_bytes(row.task.memory),
            row.prefix,
            row.task.command
        )
        .map_err(io_error)?;
    }
    Ok(())
}

fn ask(question: &str) -> String {
    eprint!("{question} ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    answer.trim().to_lowercase()
}

pub fn ptree(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("BUILTIN_USAGE", USAGE);
    let want = match args {
        [_] => None,
        [_, flag] if flag.starts_with('-') => return Err(usage()),
        [_, want] => Some(want.as_str()),
        _ => return Err(usage()),
    };
    let root = Root::real();
    let me = std::process::id();
    let not_found = || {
        ShellError::new(
            "PTREE_NOT_FOUND",
            tr(&format!(
                "ptree: no process matches {}",
                want.unwrap_or_default()
            ))
            .into_owned(),
        )
    };
    if !crate::picker::at_terminal(io) {
        let tasks = root.processes();
        print(&rows(&tasks, want, me).ok_or_else(not_found)?, io)?;
        return Ok(0);
    }
    let actions = [PickAction::new(
        PickActionKey::Delete,
        tr("stop the process").into_owned(),
    )];
    let mut stopped = false;
    loop {
        let tasks = root.processes();
        let Some(found) = rows(&tasks, want, me) else {
            // What matched is gone: stopped from here.
            return match stopped {
                true => Ok(0),
                false => Err(not_found()),
            };
        };
        let pick = hzksh_api::Pick {
            title: "ptree".to_owned(),
            items: found
                .iter()
                .map(|row| hzksh_api::PickItem {
                    value: format!("{}{} {}", row.prefix, row.task.name, row.task.pid),
                    detail: detail(&row.task, me),
                    tags: 0,
                })
                .collect(),
            ..hzksh_api::Pick::default()
        };
        let Some(chosen) = crate::picker::run_with_actions(pick, &shell.cwd, None, &actions) else {
            return Ok(0);
        };
        let Some(task) = chosen.values.first().and_then(|value| {
            let pid: u32 = value.rsplit(' ').next()?.parse().ok()?;
            tasks.iter().find(|task| task.pid == pid).cloned()
        }) else {
            return Ok(0);
        };
        if chosen.action.is_none() {
            writeln!(io.stdout, "{}", task.pid).map_err(io_error)?;
            return Ok(0);
        }
        if let Some(why) = refusal(&tasks, task.pid, me) {
            eprintln!("{why}");
            continue;
        }
        let below = targets(&tasks, task.pid, true).len() - 1;
        let question = match below {
            0 => tr(&format!("stop {} ({})? [y/N]", task.name, task.pid)).into_owned(),
            _ => tr(&format!(
                "stop {} ({})? y: only it, b: with the {below} below it [y/b/N]",
                task.name, task.pid
            ))
            .into_owned(),
        };
        let answer = ask(&question);
        let branch = below > 0 && answer.starts_with('b');
        if !branch && !crate::cli::clean::yes(&answer) {
            continue;
        }
        for (pid, why) in stop(&root, &targets(&tasks, task.pid, branch), GRACE) {
            eprintln!("ptree: {pid}: {why}");
        }
        stopped = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(pid: u32, ppid: u32, name: &str) -> Task {
        Task {
            pid,
            ppid,
            uid: Some(1000),
            name: name.to_owned(),
            command: format!("/usr/bin/{name} --flag"),
            state: 'S',
            cpu: 0.0,
            memory: 0,
        }
    }

    /// init → login → hzksh (the shell, 30) → node 40 → node 41, 42;
    /// init → cron 20; kthreadd → kworker.
    fn system() -> Vec<Task> {
        vec![
            task(1, 0, "init"),
            task(2, 0, "kthreadd"),
            task(3, 2, "kworker"),
            task(10, 1, "login"),
            task(20, 1, "cron"),
            task(30, 10, "hzksh"),
            task(40, 30, "node"),
            task(41, 40, "node"),
            task(42, 40, "esbuild"),
        ]
    }

    fn lines(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| format!("{}{}", row.prefix, row.task.name))
            .collect()
    }

    #[test]
    fn the_whole_tree_is_drawn_without_kernel_threads() {
        let tasks = system();
        let drawn = lines(&rows(&tasks, None, 30).unwrap());
        assert_eq!(
            drawn,
            [
                "init",
                "├─ login",
                "│  └─ hzksh",
                "│     └─ node",
                "│        ├─ node",
                "│        └─ esbuild",
                "└─ cron",
            ]
        );
    }

    #[test]
    fn a_pid_or_a_name_picks_its_branches() {
        let tasks = system();
        assert_eq!(
            lines(&rows(&tasks, Some("40"), 30).unwrap()),
            ["node", "├─ node", "└─ esbuild"]
        );
        // The inner node is drawn inside the outer one's branch, once.
        assert_eq!(
            lines(&rows(&tasks, Some("NODE"), 30).unwrap()),
            ["node", "├─ node", "└─ esbuild"]
        );
        assert_eq!(
            lines(&rows(&tasks, Some("kworker"), 30).unwrap()),
            ["kworker"]
        );
        assert!(rows(&tasks, Some("nothing-like-it"), 30).is_none());
        assert!(rows(&tasks, Some("999"), 30).is_none());
        // The shell's own line holds the name it was asked for.
        assert!(rows(&tasks, Some("hzksh"), 30).is_none());
    }

    #[test]
    fn pid_1_the_shell_and_what_it_runs_under_are_never_stopped() {
        let tasks = system();
        assert!(refusal(&tasks, 1, 30).is_some());
        assert!(refusal(&tasks, 30, 30).is_some());
        assert!(refusal(&tasks, 10, 30).is_some());
        assert!(refusal(&tasks, 40, 30).is_none());
        assert!(refusal(&tasks, 20, 30).is_none());
        assert_eq!(targets(&tasks, 40, true), [41, 42, 40]);
        assert_eq!(targets(&tasks, 40, false), [40]);
    }

    #[test]
    fn term_first_then_kill_for_what_stays() {
        use std::io::BufRead;
        use std::os::unix::process::ExitStatusExt;
        use std::process::{Command, Stdio};
        let mut polite = Command::new("sleep").arg("30").spawn().unwrap();
        let mut stubborn = Command::new("sh")
            .args([
                "-c",
                "trap '' TERM; echo ready; while :; do sleep 0.05; done",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        let _ = std::io::BufReader::new(stubborn.stdout.take().unwrap()).read_line(&mut ready);
        assert_eq!(ready.trim(), "ready");
        let pids = [polite.id(), stubborn.id()];
        let failed = stop(&Root::real(), &pids, Duration::from_millis(300));
        let polite = polite.wait().unwrap();
        let stubborn = stubborn.wait().unwrap();
        assert!(failed.is_empty(), "{failed:?}");
        assert_eq!(polite.signal(), Some(15));
        assert_eq!(stubborn.signal(), Some(9));
    }
}
