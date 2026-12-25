//! `each [-jN] TEMPLATE [ITEM...]`: runs TEMPLATE once per item, N at a
//! time (the number of CPUs by default). Without items, one per line of
//! stdin. In the template `{}` is the item, `{.}` the item without its
//! extension, `{/}` its name without the folder and `{//}` its folder; with
//! none of them, the item goes at the end.
//!
//! Each run's output is kept apart and printed whole when it ends, so two
//! runs never mix their lines. At the terminal a line shows how far it got;
//! at the end, what failed and how.

use std::io::{BufRead, IsTerminal, Read, Seek, Write};
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::{ForkResult, Pid};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::{Io, StdIo};
use crate::shell::Shell;

const USAGE: &str = "usage: each [-jN] TEMPLATE [ITEM...]  (items from stdin when none are given)";

/// The command line for `item`: its placeholders filled in, each value
/// quoted for the shell.
pub fn fill(template: &str, item: &str) -> String {
    let quote = super::core::quote;
    let path = std::path::Path::new(item);
    let name = path
        .file_name()
        .map_or_else(|| item.to_owned(), |n| n.to_string_lossy().into_owned());
    let folder = match path.parent().map(|p| p.to_string_lossy().into_owned()) {
        Some(folder) if !folder.is_empty() => folder,
        _ => ".".to_owned(),
    };
    // The extension starts at the last dot of the name, unless the name
    // starts with it (`.env`).
    let name_start = item.rfind('/').map_or(0, |slash| slash + 1);
    let stem = match item.rfind('.') {
        Some(dot) if dot > name_start => &item[..dot],
        _ => item,
    };
    let placeholders = ["{//}", "{/}", "{.}", "{}"];
    if !placeholders.iter().any(|p| template.contains(p)) {
        return format!("{template} {}", quote(item));
    }
    let mut out = String::new();
    let mut rest = template;
    while !rest.is_empty() {
        let found = placeholders
            .iter()
            .find(|placeholder| rest.starts_with(**placeholder));
        match found {
            Some(&"{//}") => out.push_str(&quote(&folder)),
            Some(&"{/}") => out.push_str(&quote(&name)),
            Some(&"{.}") => out.push_str(&quote(stem)),
            Some(_) => out.push_str(&quote(item)),
            None => {
                let next = rest.chars().next().unwrap_or_default();
                out.push(next);
                rest = &rest[next.len_utf8()..];
                continue;
            }
        }
        rest = &rest[found.map_or(0, |p| p.len())..];
    }
    out
}

struct Running {
    pid: Pid,
    item: String,
    output: std::fs::File,
}

pub fn each(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let usage = || ShellError::new("EACH_USAGE", USAGE);
    let mut rest = &args[1..];
    let mut jobs_at_once = std::thread::available_parallelism().map_or(4, usize::from);
    while let Some(flag) = rest.first().filter(|arg| arg.starts_with('-')) {
        let value = match flag.as_str() {
            "-j" => {
                rest = &rest[1..];
                rest.first().map(String::as_str)
            }
            other => other.strip_prefix("-j"),
        };
        jobs_at_once = value
            .and_then(|text| text.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .ok_or_else(usage)?;
        rest = &rest[1..];
    }
    let (template, given) = rest.split_first().ok_or_else(usage)?;
    let items: Vec<String> = match given.is_empty() {
        false => given.to_vec(),
        true => std::io::BufReader::new(&mut *io.stdin)
            .lines()
            .map_while(Result::ok)
            .filter(|line| !line.is_empty())
            .collect(),
    };
    if items.is_empty() {
        return Ok(0);
    }
    io.stdout.flush().map_err(io_error)?;
    jobs::clear_interrupt();
    let status = jobs::catching_interrupts(|| run_all(shell, template, &items, jobs_at_once, io));
    jobs::clear_interrupt();
    status
}

fn run_all(
    shell: &mut Shell,
    template: &str,
    items: &[String],
    at_once: usize,
    io: &mut StdIo,
) -> Result<i32, ShellError> {
    let progress = std::io::stderr().is_terminal();
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    let started = Instant::now();
    let mut pending = items.iter();
    let mut running: Vec<Running> = Vec::new();
    let mut failed: Vec<(String, i32)> = Vec::new();
    let mut done = 0;
    let mut shown = false;
    loop {
        if jobs::interrupted() {
            for run in &running {
                let _ = killpg(run.pid, Signal::SIGTERM);
            }
            for run in &running {
                let _ = waitpid(run.pid, None);
            }
            clear_progress(io, &mut shown);
            return Ok(jobs::STATUS_INTERRUPTED);
        }
        while running.len() < at_once {
            let Some(item) = pending.next() else {
                break;
            };
            running.push(start(shell, &fill(template, item), item, io)?);
        }
        if running.is_empty() {
            break;
        }
        let mut ended = None;
        for (index, run) in running.iter().enumerate() {
            match waitpid(run.pid, Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::Exited(_, code)) => ended = Some((index, code)),
                Ok(WaitStatus::Signaled(_, signal, _)) => {
                    ended = Some((index, 128 + signal as i32))
                }
                Ok(_) => {}
                Err(_) => ended = Some((index, 1)),
            }
            if ended.is_some() {
                break;
            }
        }
        let Some((index, code)) = ended else {
            if progress {
                draw_progress(io, &colors, done, items.len(), failed.len(), &mut shown);
            }
            std::thread::sleep(Duration::from_millis(20));
            continue;
        };
        let mut run = running.swap_remove(index);
        clear_progress(io, &mut shown);
        let mut text = Vec::new();
        let _ = run.output.rewind();
        let _ = run.output.read_to_end(&mut text);
        io.stdout.write_all(&text).map_err(io_error)?;
        io.stdout.flush().map_err(io_error)?;
        done += 1;
        if code != 0 {
            failed.push((run.item, code));
        }
    }
    clear_progress(io, &mut shown);
    let took = jobs::elapsed(started.elapsed());
    if failed.is_empty() {
        if progress {
            let line = crate::i18n::tr(&format!("{done} done in {took}")).into_owned();
            let _ = writeln!(
                io.stderr,
                "{}",
                colors.paint(hzksh_api::ui::Role::Ok, &format!("✓ {line}"))
            );
        }
        return Ok(0);
    }
    let count = failed.len();
    let total = items.len();
    let line = crate::i18n::tr(&format!("{count} of {total} failed")).into_owned();
    let _ = writeln!(
        io.stderr,
        "{}",
        colors.paint(hzksh_api::ui::Role::Error, &format!("✗ {line}"))
    );
    for (item, code) in &failed {
        let _ = writeln!(
            io.stderr,
            "  {item}  {}",
            crate::i18n::tr(&format!("exit {code}"))
        );
    }
    Ok(1)
}

fn draw_progress(
    io: &mut StdIo,
    colors: &hzksh_api::ui::Colors,
    done: usize,
    total: usize,
    failed: usize,
    shown: &mut bool,
) {
    let mut line = format!("{done}/{total}");
    if failed > 0 {
        line.push_str(", ");
        line.push_str(&crate::i18n::tr(&format!("{failed} failed")));
    }
    let _ = write!(
        io.stderr,
        "\r{}\x1b[K",
        colors.paint(hzksh_api::ui::Role::Muted, &line)
    );
    let _ = io.stderr.flush();
    *shown = true;
}

fn clear_progress(io: &mut StdIo, shown: &mut bool) {
    if std::mem::take(shown) {
        let _ = write!(io.stderr, "\r\x1b[K");
        let _ = io.stderr.flush();
    }
}

/// A file with no name, for one run's output.
fn output_file() -> std::io::Result<std::fs::File> {
    let path = std::env::temp_dir().join(format!(
        "hzksh-each-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos())
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

/// Forks a copy of the shell that runs `line` in a process group of its
/// own, reading nothing (stdin may hold the items) and writing to a file.
fn start(shell: &mut Shell, line: &str, item: &str, io: &StdIo) -> Result<Running, ShellError> {
    let failed = |error: std::io::Error| ShellError::new("EACH_FAILED", error.to_string());
    let output = output_file().map_err(failed)?;
    let aliases = &shell.aliases;
    let program = crate::parse::parse(line, &|name: &str| aliases.get(name).cloned())?;
    let mut streams = io.streams.try_clone().map_err(failed)?;
    let null: OwnedFd = std::fs::File::open("/dev/null").map_err(failed)?.into();
    let out: OwnedFd = output.try_clone().map_err(failed)?.into();
    let err: OwnedFd = output.try_clone().map_err(failed)?.into();
    streams.0 = [Io::Fd(null), Io::Fd(out), Io::Fd(err)];
    // SAFETY: the child runs shell code on its own copy and exits.
    let fork = unsafe { nix::unistd::fork() }
        .map_err(|error| ShellError::new("EACH_FAILED", error.to_string()))?;
    match fork {
        ForkResult::Parent { child } => {
            if !shell.keep_group {
                let _ = nix::unistd::setpgid(child, child);
            }
            Ok(Running {
                pid: child,
                item: item.to_owned(),
                output,
            })
        }
        ForkResult::Child => {
            shell.subshell += 1;
            if !shell.keep_group {
                let _ = nix::unistd::setpgid(Pid::from_raw(0), Pid::from_raw(0));
            }
            jobs::reset_signals();
            shell.job_control = None;
            let status = crate::exec::run_program(shell, &program, &streams);
            std::process::exit(status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_fill_in_quoted() {
        assert_eq!(
            fill("cwebp {} -o {.}.webp", "a b.png"),
            "cwebp 'a b.png' -o 'a b'.webp"
        );
        assert_eq!(fill("echo {/} {//}", "photos/x.jpg"), "echo x.jpg photos");
        assert_eq!(fill("echo {//}", "x.jpg"), "echo .");
        assert_eq!(fill("gzip", "log.txt"), "gzip log.txt");
        // A dot in a folder, or a leading dot, is not an extension.
        assert_eq!(fill("echo {.}", "v1.2/readme"), "echo v1.2/readme");
        assert_eq!(fill("echo {.}", ".env"), "echo .env");
    }
}
