//! Processes and the ports they listen on, read from `/proc` (Linux): for
//! `port` and for Tab after `kill`. Only the user's own processes show
//! their details; the kernel hides the others' open files.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

/// One process of the user.
#[derive(Debug, Clone, PartialEq)]
pub struct Process {
    pub pid: u32,
    /// The program name (`comm`).
    pub name: String,
    /// The command line, arguments joined by spaces.
    pub command: String,
    pub cwd: Option<PathBuf>,
    /// Average CPU use over its life, in percent of one core (as `ps`).
    pub cpu: f32,
    /// Resident memory, in bytes.
    pub memory: u64,
}

fn proc_root() -> &'static Path {
    Path::new("/proc")
}

/// How long the output may stay open once the program ended.
const STRAGGLERS: Duration = Duration::from_millis(200);

/// Runs `command` in a process group of its own and returns its status and
/// stdout, read while it runs; `None` past `limit`. Whatever still holds
/// the pipe then (a grandchild too) is killed with the group, so reading
/// never outlasts the limit.
pub fn output_in_group(mut command: Command, limit: Duration) -> Option<(ExitStatus, Vec<u8>)> {
    let mut child = command
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()
        .ok()?;
    let group = Pid::from_raw(i32::try_from(child.id()).ok()?);
    let mut stdout = child.stdout.take()?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            _ => {
                let _ = killpg(group, Signal::SIGKILL);
                let _ = child.wait();
                return None;
            }
        }
    };
    let bytes = receiver.recv_timeout(STRAGGLERS).or_else(|_| {
        let _ = killpg(group, Signal::SIGKILL);
        receiver.recv_timeout(STRAGGLERS)
    });
    Some((status, bytes.ok()?))
}

/// Seconds since boot.
fn uptime() -> Option<f64> {
    let text = std::fs::read_to_string(proc_root().join("uptime")).ok()?;
    text.split_whitespace().next()?.parse().ok()
}

pub(crate) fn clock_ticks() -> f64 {
    nix::unistd::sysconf(nix::unistd::SysconfVar::CLK_TCK)
        .ok()
        .flatten()
        .map_or(100.0, |ticks| ticks as f64)
}

pub(crate) fn page_size() -> u64 {
    nix::unistd::sysconf(nix::unistd::SysconfVar::PAGE_SIZE)
        .ok()
        .flatten()
        .and_then(|size| u64::try_from(size).ok())
        .unwrap_or(4096)
}

/// The fields of `/proc/PID/stat` after the name, which may hold spaces
/// and parentheses: `(name)` is cut at its last `)`.
pub(crate) fn stat_fields(stat: &str) -> Option<(&str, Vec<&str>)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = &stat[open + 1..close];
    Some((name, stat[close + 1..].split_whitespace().collect()))
}

/// Process `pid`, if it is still there and readable.
pub fn read(pid: u32) -> Option<Process> {
    let dir = proc_root().join(pid.to_string());
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    let (name, fields) = stat_fields(&stat)?;
    // After the name: state is field 3 of the file, so index 0 here;
    // utime 14, stime 15, starttime 22.
    let number = |field: usize| {
        fields
            .get(field - 3)
            .and_then(|value| value.parse::<f64>().ok())
    };
    let ticks = clock_ticks();
    let busy = (number(14)? + number(15)?) / ticks;
    let elapsed = uptime()? - number(22)? / ticks;
    let cpu = match elapsed > 0.0 {
        true => (busy / elapsed * 100.0) as f32,
        false => 0.0,
    };
    let memory = std::fs::read_to_string(dir.join("statm"))
        .ok()
        .and_then(|statm| statm.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map_or(0, |pages| pages * page_size());
    let command = std::fs::read(dir.join("cmdline"))
        .ok()
        .map(|raw| {
            raw.split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .filter(|command| !command.is_empty())
        .unwrap_or_else(|| format!("[{name}]"));
    Some(Process {
        pid,
        name: name.to_owned(),
        command,
        cwd: std::fs::read_link(dir.join("cwd")).ok(),
        cpu,
        memory,
    })
}

fn pids() -> Vec<u32> {
    std::fs::read_dir(proc_root())
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The user's processes, busiest first; the shell itself left out.
pub fn own() -> Vec<Process> {
    let me = nix::unistd::getuid().as_raw();
    let shell = std::process::id();
    let mut found: Vec<Process> = pids()
        .into_iter()
        .filter(|pid| *pid != shell)
        .filter(|pid| {
            std::fs::metadata(proc_root().join(pid.to_string()))
                .is_ok_and(|meta| std::os::unix::fs::MetadataExt::uid(&meta) == me)
        })
        .filter_map(read)
        .collect();
    found.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
    found
}

/// The socket inodes bound to `port` in a `/proc/net/{tcp,udp}[6]` table:
/// TCP ones listening, UDP ones bound.
pub fn sockets_on(table: &str, port: u16, tcp: bool) -> Vec<u64> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let local = fields.get(1)?;
            let (_, hex) = local.rsplit_once(':')?;
            let bound = u16::from_str_radix(hex, 16).ok()?;
            let listening = !tcp || *fields.get(3)? == "0A";
            (bound == port && listening).then(|| fields.get(9)?.parse().ok())?
        })
        .collect()
}

/// What holds `port`: the processes owning its sockets, and whether a
/// socket is there that no process of the user owns.
pub fn on_port(port: u16) -> (Vec<Process>, bool) {
    let mut inodes = Vec::new();
    for (file, tcp) in [
        ("tcp", true),
        ("tcp6", true),
        ("udp", false),
        ("udp6", false),
    ] {
        if let Ok(table) = std::fs::read_to_string(proc_root().join("net").join(file)) {
            inodes.extend(sockets_on(&table, port, tcp));
        }
    }
    inodes.retain(|inode| *inode != 0);
    if inodes.is_empty() {
        return (Vec::new(), false);
    }
    let wanted: Vec<String> = inodes
        .iter()
        .map(|inode| format!("socket:[{inode}]"))
        .collect();
    let mut owners: Vec<Process> = pids()
        .into_iter()
        .filter(|pid| {
            std::fs::read_dir(proc_root().join(pid.to_string()).join("fd")).is_ok_and(|fds| {
                fds.filter_map(Result::ok).any(|fd| {
                    std::fs::read_link(fd.path()).is_ok_and(|target| {
                        wanted
                            .iter()
                            .any(|socket| target.as_os_str() == socket.as_str())
                    })
                })
            })
        })
        .filter_map(read)
        .collect();
    owners.dedup_by_key(|process| process.pid);
    let hidden = owners.is_empty();
    (owners, hidden)
}

/// `123 MB`, `1.5 GB`.
pub fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let megabytes = bytes as f64 / MB;
    match megabytes >= 1024.0 {
        true => format!("{:.1} GB", megabytes / 1024.0),
        false => format!("{megabytes:.0} MB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listening_sockets_are_read_from_the_table() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   \
            0: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1 0\n   \
            1: 0100007F:0BB8 0100007F:D431 01 00000000:00000000 00:00000000 00000000  1000        0 4343 1 0\n";
        assert_eq!(sockets_on(table, 3000, true), [4242]);
        assert_eq!(sockets_on(table, 3001, true), Vec::<u64>::new());
        assert_eq!(sockets_on(table, 3000, false), [4242, 4343]);
    }

    #[test]
    fn names_with_parentheses_are_read_whole() {
        let (name, fields) = stat_fields("42 (my (odd) prog) S 1 42").unwrap();
        assert_eq!(name, "my (odd) prog");
        assert_eq!(fields[0], "S");
    }

    #[test]
    fn this_process_can_be_read() {
        let me = read(std::process::id()).unwrap();
        assert!(me.memory > 0);
        assert!(me.cwd.is_some());
    }

    #[test]
    fn a_listening_socket_names_its_process() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (owners, hidden) = on_port(port);
        assert!(!hidden);
        assert!(
            owners
                .iter()
                .any(|process| process.pid == std::process::id())
        );
    }

    #[test]
    fn sizes_read_like_people_write_them() {
        assert_eq!(human_bytes(120 * 1024 * 1024), "120 MB");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024 / 2), "1.5 GB");
    }
}
