//! `waitfor port|file|url|pid|cmd TARGET [-t TIME] [-- COMMAND...]`: waits
//! until something happens, showing for how long, then runs the command.
//! A wait longer than 10 s ends with a desktop notice, sent the way
//! `[plugins.bgnotify] method` says.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::io_error;
use super::tools::{code, duration, pause};
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str =
    "usage: waitfor [-t TIME] port N | file PATH | url URL | pid N | cmd CODE [-- COMMAND...]";
/// A wait this long gets a desktop notice when it ends.
const NOTIFY_AFTER: Duration = Duration::from_secs(10);
/// How long one try may take.
const TRY: Duration = Duration::from_secs(2);

fn usage(message: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", message.to_owned())
}

/// What to wait for.
#[derive(Debug, PartialEq)]
enum Target {
    /// `host:port`, `localhost` by default.
    Port(String, u16),
    File(PathBuf),
    Url(String),
    Pid(i32),
    Cmd(String),
}

/// The words before `--`, and the command after it.
struct Request {
    target: Target,
    shown: String,
    timeout: Option<Duration>,
    then: Vec<String>,
}

fn parse(shell: &Shell, args: &[String]) -> Result<Request, ShellError> {
    let (words, then) = match args.iter().position(|arg| arg == "--") {
        Some(at) => (&args[1..at], args[at + 1..].to_vec()),
        None => (&args[1..], Vec::new()),
    };
    let mut timeout = None;
    let mut positional = Vec::new();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        if word != "-t" {
            positional.push(word.as_str());
            continue;
        }
        let value = rest.next().ok_or_else(|| usage(USAGE))?;
        let time = duration(value)
            .ok_or_else(|| usage(&format!("waitfor: {value}: not a time like 60s")))?;
        timeout = Some(time);
    }
    let [kind, what] = positional.as_slice() else {
        return Err(usage(USAGE));
    };
    let target = match *kind {
        "port" => port(what).ok_or_else(|| usage(&format!("waitfor: {what}: not a port")))?,
        "file" => Target::File(shell.cwd.join(what)),
        "url" if what.starts_with("http://") || what.starts_with("https://") => {
            Target::Url((*what).to_owned())
        }
        "url" => return Err(usage(&format!("waitfor: {what}: not an http(s) URL"))),
        "pid" => Target::Pid(
            what.parse()
                .ok()
                .filter(|pid| *pid > 0)
                .ok_or_else(|| usage(&format!("waitfor: {what}: not a process id")))?,
        ),
        "cmd" => Target::Cmd((*what).to_owned()),
        _ => return Err(usage(USAGE)),
    };
    Ok(Request {
        target,
        shown: format!("{kind} {what}"),
        timeout,
        then,
    })
}

/// `5432`, `db:5432`, `[::1]:5432`.
fn port(text: &str) -> Option<Target> {
    let (host, number) = match text.rsplit_once(':') {
        Some((host, number)) => (host.trim_matches(['[', ']']), number),
        None => ("localhost", text),
    };
    let number: u16 = number.parse().ok().filter(|n| *n > 0)?;
    (!host.is_empty()).then(|| Target::Port(host.to_owned(), number))
}

fn port_open(host: &str, port: u16) -> bool {
    let Ok(addresses) = (host, port).to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|address| TcpStream::connect_timeout(&address, TRY).is_ok())
}

fn process_alive(pid: i32) -> bool {
    use nix::errno::Errno;
    match nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None) {
        Ok(()) => true,
        // Someone else's process: it is there, only not ours to signal.
        Err(error) => error == Errno::EPERM,
    }
}

/// `http://host:port/path` as (host, port, path).
pub(super) fn http_parts(url: &str) -> Option<(String, u16, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], &rest[at..]),
        None => (rest, "/"),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port) = match authority.strip_prefix('[') {
        Some(bracketed) => {
            let (host, after) = bracketed.split_once(']')?;
            match after.strip_prefix(':') {
                Some(port) => (host, port.parse().ok()?),
                None => (host, 80),
            }
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().ok()?),
            None => (authority, 80),
        },
    };
    (!host.is_empty()).then(|| (host.to_owned(), port, path.to_owned()))
}

/// The status of a response's first line, `HTTP/1.1 200 OK`.
pub(super) fn http_status(first_line: &str) -> Option<u16> {
    let mut words = first_line.split_whitespace();
    words.next().filter(|word| word.starts_with("HTTP/"))?;
    words.next()?.parse().ok()
}

/// A plain `http://` URL answers below 400, asked by the shell itself.
fn http_ready(url: &str) -> bool {
    let Some((host, port, path)) = http_parts(url) else {
        return false;
    };
    let Ok(addresses) = (host.as_str(), port).to_socket_addrs() else {
        return false;
    };
    for address in addresses {
        let Ok(mut stream) = TcpStream::connect_timeout(&address, TRY) else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(TRY));
        let _ = stream.set_write_timeout(Some(TRY));
        let request = format!(
            "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: hzksh\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(request.as_bytes()).is_err() {
            continue;
        }
        let mut head = [0u8; 64];
        let read = stream.read(&mut head).unwrap_or(0);
        let text = String::from_utf8_lossy(&head[..read]);
        let line = text.lines().next().unwrap_or_default();
        return http_status(line).is_some_and(|status| (200..400).contains(&status));
    }
    false
}

/// An `https://` URL needs `curl` or `wget`: the shell speaks no TLS.
fn https_checker(shell: &Shell, url: &str) -> Option<Command> {
    let path = shell.var("PATH").unwrap_or_default();
    let seconds = TRY.as_secs().to_string();
    if let Some(curl) = hzksh_api::find_program(&path, "curl") {
        let mut command = Command::new(curl);
        command.args(["-fsS", "-o", "/dev/null", "--max-time", &seconds, "--", url]);
        return Some(command);
    }
    let wget = hzksh_api::find_program(&path, "wget")?;
    let mut command = Command::new(wget);
    command.args(["-q", "-T", &seconds, "-O", "/dev/null", "--", url]);
    Some(command)
}

fn url_ready(shell: &Shell, url: &str) -> Result<bool, ShellError> {
    if url.starts_with("http://") {
        return Ok(http_ready(url));
    }
    let mut command = https_checker(shell, url).ok_or_else(|| {
        ShellError::new(
            "WAITFOR_NO_CLIENT",
            format!(
                "waitfor: {url} needs curl or wget to be checked; install one, or wait for its port with `waitfor port N`"
            ),
        )
    })?;
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(status.is_ok_and(|status| status.success()))
}

/// One look: whether it happened.
fn happened(shell: &mut Shell, target: &Target) -> Result<bool, ShellError> {
    Ok(match target {
        Target::Port(host, port) => port_open(host, *port),
        Target::File(path) => path.exists(),
        Target::Url(url) => url_ready(shell, url)?,
        Target::Pid(pid) => !process_alive(*pid),
        Target::Cmd(code) => {
            crate::exec::run_line(shell, &format!("{{ {code}\n}} >/dev/null 2>&1")) == 0
        }
    })
}

fn seconds(time: Duration) -> String {
    hzksh_seg_duration::format_duration(Duration::from_secs(time.as_secs()))
}

/// The desktop notice for a long wait.
/// The desktop notice for a long wait, kept for `notifs` with the line
/// that waited.
fn notify(shell: &Shell, text: &str, status: i32, args: &[String]) {
    let method = super::later::notify_method(shell);
    hzksh_plugin_bgnotify::notify(&method, "waitfor", text, shell);
    let line = super::later::command_line(args);
    super::later::record(shell, "waitfor", Some(status), &line, text);
}

pub fn waitfor(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let request = parse(shell, args)?;
    let progress = io.stderr_tty();
    let started = Instant::now();
    let mut shown_at = None::<u64>;
    let clear = |io: &mut StdIo, progress: bool| -> Result<(), ShellError> {
        match progress {
            true => write!(io.stderr, "\r\x1b[K").map_err(io_error),
            false => Ok(()),
        }
    };
    loop {
        if happened(shell, &request.target)? {
            break;
        }
        if jobs::interrupted() {
            clear(io, progress && shown_at.is_some())?;
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        let waited = started.elapsed();
        if request.timeout.is_some_and(|limit| waited >= limit) {
            clear(io, progress && shown_at.is_some())?;
            let text = tr(&format!(
                "{}: not ready after {}, giving up",
                request.shown,
                seconds(waited)
            ))
            .into_owned();
            writeln!(io.stderr, "{text}").map_err(io_error)?;
            if waited >= NOTIFY_AFTER {
                notify(shell, &text, 1, args);
            }
            return Ok(1);
        }
        if progress && shown_at != Some(waited.as_secs()) {
            shown_at = Some(waited.as_secs());
            let line = tr(&format!(
                "waiting for {}: {}",
                request.shown,
                seconds(waited)
            ))
            .into_owned();
            write!(io.stderr, "\r\x1b[K{line}").map_err(io_error)?;
            io.stderr.flush().map_err(io_error)?;
        }
        let step = match request.target {
            Target::Url(_) | Target::Cmd(_) => Duration::from_secs(1),
            _ => Duration::from_millis(250),
        };
        let step = match request.timeout {
            Some(limit) => step.min(limit.saturating_sub(started.elapsed())),
            None => step,
        };
        if !pause(step) {
            clear(io, progress && shown_at.is_some())?;
            return Ok(jobs::STATUS_INTERRUPTED);
        }
    }
    let waited = started.elapsed();
    if progress && shown_at.is_some() {
        clear(io, true)?;
        let text = tr(&format!(
            "{}: ready after {}",
            request.shown,
            seconds(waited)
        ))
        .into_owned();
        writeln!(io.stderr, "{text}").map_err(io_error)?;
    }
    if waited >= NOTIFY_AFTER {
        let text = tr(&format!(
            "{}: ready after {}",
            request.shown,
            seconds(waited)
        ))
        .into_owned();
        notify(shell, &text, 0, args);
    }
    match request.then.is_empty() {
        true => Ok(0),
        false => run_here(shell, &code(&request.then), io),
    }
}

/// Runs `source` with the builtin's own streams, as `eval` does, so
/// `waitfor ... -- cmd > file` sends the command's output there.
fn run_here(shell: &mut Shell, source: &str, io: &mut StdIo) -> Result<i32, ShellError> {
    let aliases = &shell.aliases;
    let program = crate::parse::parse(source, &|n: &str| aliases.get(n).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    crate::error::from_here(|| {
        crate::exec::nested(shell, "waitfor", |shell| {
            Ok(crate::exec::run_program(shell, &program, &io.streams))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn shell() -> Shell {
        Shell::new(crate::shell::Vars::default(), PathBuf::from("/work"))
    }

    #[test]
    fn targets_times_and_the_command_after() {
        let shell = shell();
        let request = parse(&shell, &words("waitfor -t 60s port 5432 -- make test")).unwrap();
        assert_eq!(request.target, Target::Port("localhost".into(), 5432));
        assert_eq!(request.timeout, Some(Duration::from_secs(60)));
        assert_eq!(request.then, ["make", "test"]);
        assert_eq!(request.shown, "port 5432");
        let request = parse(&shell, &words("waitfor file build/ok -t 2")).unwrap();
        assert_eq!(request.target, Target::File("/work/build/ok".into()));
        assert_eq!(
            parse(&shell, &words("waitfor port db:6379"))
                .unwrap()
                .target,
            Target::Port("db".into(), 6379)
        );
        assert_eq!(
            parse(&shell, &words("waitfor pid 42")).unwrap().target,
            Target::Pid(42)
        );
        for bad in [
            "waitfor",
            "waitfor port",
            "waitfor port x",
            "waitfor port 0",
            "waitfor pid -3",
            "waitfor url ftp://x",
            "waitfor disk 1",
            "waitfor -t soon port 1",
            "waitfor port 1 -t",
        ] {
            assert!(parse(&shell, &words(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_are_split_and_answers_read() {
        assert_eq!(
            http_parts("http://localhost:3000/health?x=1"),
            Some(("localhost".into(), 3000, "/health?x=1".into()))
        );
        assert_eq!(
            http_parts("http://example.com"),
            Some(("example.com".into(), 80, "/".into()))
        );
        assert_eq!(
            http_parts("http://[::1]:8080/"),
            Some(("::1".into(), 8080, "/".into()))
        );
        assert_eq!(http_parts("https://x"), None);
        assert_eq!(http_status("HTTP/1.1 204 No Content"), Some(204));
        assert_eq!(http_status("SSH-2.0-OpenSSH"), None);
    }

    #[test]
    fn a_local_server_is_seen() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            // The port check's connection, then the request.
            drop(listener.accept().unwrap());
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 512];
            let _ = stream.read(&mut buffer);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        assert!(port_open("127.0.0.1", port));
        assert!(http_ready(&format!("http://127.0.0.1:{port}/")));
        server.join().unwrap();
        assert!(process_alive(std::process::id() as i32));
    }
}
