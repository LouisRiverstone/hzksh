//! Questions for scripts: `ask`, `confirm`, `choose` and `spin`, drawn on
//! stderr in the theme's colors so `$(ask ...)` gets only the answer.
//! Away from a terminal nothing waits for a key: `ask` takes its default
//! (or fails with 2), `confirm` says no, `choose` takes the first item and
//! `spin` only runs the command.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::{Io, StdIo};
use crate::shell::Shell;

/// `ask` with no answer to give: no terminal and no `-d`.
const STATUS_NO_ANSWER: i32 = 2;
const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FRAME: Duration = Duration::from_millis(80);

fn usage(text: &str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", text.to_owned())
}

pub(super) fn fd_of(io: &Io, own: RawFd) -> RawFd {
    match io {
        Io::Inherit => own,
        Io::Fd(fd) => fd.as_raw_fd(),
    }
}

fn is_terminal(io: &Io, own: RawFd) -> bool {
    // SAFETY: only asked about; the descriptor stays open meanwhile.
    let fd = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd_of(io, own)) };
    std::io::IsTerminal::is_terminal(&fd)
}

/// Someone can answer: the question shows on a terminal and the keys come
/// from one. stdout may be captured (`name=$(ask Name?)`).
fn answerable(io: &StdIo) -> bool {
    is_terminal(&io.streams.0[0], 0) && is_terminal(&io.streams.0[2], 2)
}

fn colors(io: &StdIo) -> Colors {
    let color = is_terminal(&io.streams.0[2], 2) && crate::error::no_color_unset();
    crate::theme::current_theme().colors(color)
}

/// One line from the input without its newline; `None` at the end of the
/// input or on Ctrl+C (then [`jobs::interrupted`] says which).
pub(super) fn answer_line(input: &mut dyn Read) -> Option<String> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return (!line.is_empty()).then(|| String::from_utf8_lossy(&line).into()),
            Ok(_) if byte[0] == b'\n' => return Some(String::from_utf8_lossy(&line).into()),
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {
                if jobs::interrupted() {
                    return None;
                }
            }
            Err(_) => return None,
        }
    }
}

/// The question as it shows: in the accent color, the default muted.
fn question_line(colors: &Colors, question: &str, hint: Option<&str>) -> String {
    let mut line = colors.paint(Role::Accent, question);
    if let Some(hint) = hint.filter(|hint| !hint.is_empty()) {
        line.push(' ');
        line.push_str(&colors.paint(Role::Muted, &format!("({hint})")));
    }
    line.push(' ');
    line
}

/// What `ask` was given.
#[derive(Debug, Default, PartialEq)]
struct Ask {
    question: String,
    default: Option<String>,
    secret: bool,
}

fn parse_ask(args: &[String]) -> Result<Ask, ShellError> {
    const USAGE: &str = "usage: ask QUESTION [-d DEFAULT] [--secret]";
    let mut parsed = Ask::default();
    let mut words = Vec::new();
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-d" | "--default" => {
                let value = rest.next().ok_or_else(|| usage(USAGE))?;
                parsed.default = Some(value.clone());
            }
            "-s" | "--secret" => parsed.secret = true,
            "--" => words.extend(rest.by_ref().cloned()),
            flag if flag.starts_with('-') && flag.len() > 1 => return Err(usage(USAGE)),
            _ => words.push(arg.clone()),
        }
    }
    if words.is_empty() {
        return Err(usage(USAGE));
    }
    parsed.question = words.join(" ");
    Ok(parsed)
}

/// `ask QUESTION [-d DEFAULT] [--secret]`: prints the answer typed (the
/// default for an empty one). `--secret` does not show what is typed.
pub fn ask(_shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let parsed = parse_ask(args)?;
    if !answerable(io) {
        let Some(default) = parsed.default else {
            let text = crate::i18n::tr("ask: no terminal to answer on and no -d DEFAULT");
            writeln!(io.stderr, "{text}").map_err(io_error)?;
            return Ok(STATUS_NO_ANSWER);
        };
        writeln!(io.stdout, "{default}").map_err(io_error)?;
        return Ok(0);
    }
    let hint = match parsed.secret {
        true => None,
        false => parsed.default.as_deref(),
    };
    let line = question_line(&colors(io), &parsed.question, hint);
    write!(io.stderr, "{line}").map_err(io_error)?;
    io.stderr.flush().map_err(io_error)?;
    let typed = {
        let _mode = parsed
            .secret
            .then(|| super::flow::TerminalMode::new(fd_of(&io.streams.0[0], 0), false, true));
        answer_line(&mut io.stdin)
    };
    if parsed.secret {
        writeln!(io.stderr).map_err(io_error)?;
    }
    if jobs::interrupted() {
        return Ok(jobs::STATUS_INTERRUPTED);
    }
    let answer = match (typed, parsed.default) {
        (Some(typed), Some(default)) if typed.is_empty() => default,
        (Some(typed), _) => typed,
        (None, Some(default)) => default,
        (None, None) => return Ok(1),
    };
    writeln!(io.stdout, "{answer}").map_err(io_error)?;
    Ok(0)
}

/// Asks `question` with `[y/N]` on the terminal; `false` away from one,
/// for any answer but yes, and on Ctrl+C.
pub(super) fn agrees(io: &mut StdIo, question: &str) -> Result<bool, ShellError> {
    if !answerable(io) {
        return Ok(false);
    }
    let colors = colors(io);
    let line = format!(
        "{}{} ",
        question_line(&colors, question, None),
        colors.paint(Role::Muted, &crate::i18n::tr("[y/N]"))
    );
    write!(io.stderr, "{line}").map_err(io_error)?;
    io.stderr.flush().map_err(io_error)?;
    let answer = jobs::interrupting_reads(|| answer_line(&mut io.stdin)).unwrap_or_default();
    Ok(!jobs::interrupted() && crate::cli::clean::yes(&answer))
}

/// `confirm QUESTION`: 0 for yes, 1 for anything else; away from a
/// terminal the answer is no.
pub fn confirm(_shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.len() < 2 {
        return Err(usage("usage: confirm QUESTION"));
    }
    let yes = agrees(io, &args[1..].join(" "))?;
    if jobs::interrupted() {
        return Ok(jobs::STATUS_INTERRUPTED);
    }
    Ok(i32::from(!yes))
}

/// The items `choose` offers: its arguments, else one a line of the input.
fn items(args: &[String], io: &mut StdIo) -> Result<Vec<String>, ShellError> {
    let given: Vec<String> = match args.get(1).map(String::as_str) {
        Some("--") => args[2..].to_vec(),
        _ => args[1..].to_vec(),
    };
    if !given.is_empty() || is_terminal(&io.streams.0[0], 0) {
        return Ok(given);
    }
    let mut text = Vec::new();
    io.stdin.read_to_end(&mut text).map_err(io_error)?;
    Ok(String::from_utf8_lossy(&text)
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// `choose ITEM...` (or one a line of the input): prints the one picked;
/// 1 when closed with Esc. Away from a terminal, prints the first.
pub fn choose(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args
        .get(1)
        .is_some_and(|arg| arg.starts_with('-') && arg != "--")
    {
        return Err(usage("usage: choose ITEM... | COMMAND | choose"));
    }
    let items = items(args, io)?;
    let Some(first) = items.first() else {
        let text = crate::i18n::tr(
            "choose: nothing to choose from: give the items as arguments or one a line on the input",
        );
        writeln!(io.stderr, "{text}").map_err(io_error)?;
        return Ok(1);
    };
    if !answerable(io) {
        writeln!(io.stdout, "{first}").map_err(io_error)?;
        return Ok(0);
    }
    let pick = hzksh_api::Pick {
        title: "choose".to_owned(),
        items: items
            .iter()
            .map(|value| hzksh_api::PickItem {
                value: value.clone(),
                detail: String::new(),
                tags: 0,
            })
            .collect(),
        ..hzksh_api::Pick::default()
    };
    let Some(chosen) = crate::picker::run(pick, &shell.cwd) else {
        return Ok(1);
    };
    let Some(value) = chosen.into_iter().next() else {
        return Ok(1);
    };
    writeln!(io.stdout, "{value}").map_err(io_error)?;
    Ok(0)
}

/// The label and the command of `spin LABEL [--] COMMAND...`.
fn parse_spin(args: &[String]) -> Result<(&str, &[String]), ShellError> {
    const USAGE: &str = "usage: spin LABEL -- COMMAND...";
    let [_, label, rest @ ..] = args else {
        return Err(usage(USAGE));
    };
    let command = match rest.first().map(String::as_str) {
        Some("--") => &rest[1..],
        _ => rest,
    };
    if command.is_empty() {
        return Err(usage(USAGE));
    }
    Ok((label, command))
}

/// A file for the output of the command while the spinner turns.
fn output_file() -> Option<(std::path::PathBuf, std::fs::File)> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = std::env::temp_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_nanos())
        .unwrap_or_default();
    let path = dir.join(format!("hzksh-spin-{}-{stamp}", std::process::id()));
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    Some((path, file))
}

/// `spin LABEL -- COMMAND...`: a spinner with LABEL until the command ends,
/// then `✓ LABEL` or `✗ LABEL` with what the command printed. Its status is
/// the command's. Output that is not the terminal (`$(spin ...)`) still
/// goes where it was sent.
pub fn spin(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (label, command) = parse_spin(args)?;
    let code = super::tools::code(command);
    let stderr_tty = is_terminal(&io.streams.0[2], 2);
    let held = stderr_tty.then(output_file).flatten();
    let Some((path, file)) = held else {
        io.stdout.flush().map_err(io_error)?;
        return Ok(crate::exec::run_line_with(shell, &code, &io.streams));
    };
    drop(file);
    let quoted = super::quote(&path.to_string_lossy());
    let redirect = match is_terminal(&io.streams.0[1], 1) {
        true => format!("> {quoted} 2>&1"),
        false => format!("2> {quoted}"),
    };
    let colors = colors(io);
    let motion = crate::ui::motion_enabled(&shell.config) && colors.enabled();
    let stop = Arc::new(AtomicBool::new(false));
    let mut out = match &io.streams.0[2] {
        Io::Fd(fd) => fd.try_clone().map(std::fs::File::from).ok(),
        Io::Inherit => None,
    };
    let spinner = motion.then(|| {
        let (stop, label) = (Arc::clone(&stop), label.to_owned());
        let frames: Vec<String> = FRAMES
            .iter()
            .map(|frame| colors.paint(Role::Accent, frame))
            .collect();
        let mut out: Box<dyn Write + Send> = match out.take() {
            Some(file) => Box::new(file),
            None => Box::new(std::io::stderr()),
        };
        std::thread::spawn(move || {
            let _ = write!(out, "\x1b[?25l");
            for frame in frames.iter().cycle() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let _ = write!(out, "\r\x1b[2K{frame} {label}");
                let _ = out.flush();
                std::thread::sleep(FRAME);
            }
            let _ = write!(out, "\r\x1b[2K\x1b[?25h");
            let _ = out.flush();
        })
    });
    io.stdout.flush().map_err(io_error)?;
    let line = format!("{{ {code}\n}} {redirect}");
    let status = crate::exec::run_line_with(shell, &line, &io.streams);
    stop.store(true, Ordering::Relaxed);
    if let Some(spinner) = spinner {
        let _ = spinner.join();
    }
    let printed = std::fs::read(&path).unwrap_or_default();
    let _ = std::fs::remove_file(&path);
    writeln!(
        io.stderr,
        "{}",
        crate::ui::done_line(label, status == 0, colors.enabled())
    )
    .map_err(io_error)?;
    if status != 0 {
        io.stderr.write_all(&printed).map_err(io_error)?;
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn ask_reads_the_question_the_default_and_secret() {
        assert_eq!(
            parse_ask(&words("ask Your name? -d Ana")).unwrap(),
            Ask {
                question: "Your name?".into(),
                default: Some("Ana".into()),
                secret: false,
            }
        );
        assert!(parse_ask(&words("ask Token: --secret")).unwrap().secret);
        assert_eq!(
            parse_ask(&words("ask -- -x")).unwrap().question,
            "-x".to_owned()
        );
        assert!(parse_ask(&words("ask")).is_err());
        assert!(parse_ask(&words("ask Name -d")).is_err());
        assert!(parse_ask(&words("ask Name --bogus")).is_err());
    }

    #[test]
    fn spin_takes_a_label_and_a_command() {
        let args = words("spin Building -- make all");
        let (label, command) = parse_spin(&args).unwrap();
        assert_eq!(label, "Building");
        assert_eq!(command, ["make", "all"]);
        let args = words("spin Building make");
        assert_eq!(parse_spin(&args).unwrap().1, ["make"]);
        assert!(parse_spin(&words("spin Building --")).is_err());
        assert!(parse_spin(&words("spin")).is_err());
    }

    #[test]
    fn the_question_shows_its_default() {
        let plain = Colors::default();
        assert_eq!(question_line(&plain, "Name?", Some("Ana")), "Name? (Ana) ");
        assert_eq!(question_line(&plain, "Name?", None), "Name? ");
    }

    #[test]
    fn an_answer_ends_at_the_newline_or_the_input() {
        assert_eq!(answer_line(&mut &b"yes\nmore"[..]).as_deref(), Some("yes"));
        assert_eq!(answer_line(&mut &b"last"[..]).as_deref(), Some("last"));
        assert_eq!(answer_line(&mut &b""[..]), None);
    }
}
