//! Builtins of the shell language: `return`, `break`, `continue`, `local`,
//! `shift`, `read`.

use std::io::Read;

use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::{Flow, Shell};

const USAGE: &str = "BUILTIN_USAGE";

fn usage(message: impl Into<String>) -> ShellError {
    ShellError::new(USAGE, message)
}

/// Optional count argument (`break 2`, `shift 3`), at least 1 when given.
fn count(args: &[String], default: usize) -> Result<usize, ShellError> {
    let Some(text) = args.get(1) else {
        return Ok(default);
    };
    text.parse::<usize>()
        .ok()
        .filter(|n| *n > 0 || default == 0)
        .ok_or_else(|| usage(format!("{}: {text}: numeric argument required", args[0])))
}

/// `return [status]`: leaves the function (or the sourced file).
pub fn return_(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if shell.calls.is_empty() && shell.sources.len() <= shell.script_sources {
        let _ = writeln!(
            io.stderr,
            "hzksh: return: can only return from a function or a sourced file"
        );
        // A special builtin failing ends a posix script.
        if shell.options.posix && shell.job_control.is_none() {
            shell.exit_requested = Some(2);
        }
        return Ok(2);
    }
    let status = match args.get(1) {
        None => shell.last_status,
        Some(text) => text
            .parse::<i64>()
            .map(exit_byte)
            .map_err(|_| usage(format!("return: {text}: numeric argument required")))?,
    };
    shell.flow = Some(Flow::Return(status));
    Ok(status)
}

/// A status as `$?` shows it: its low byte (`return -1` is 255).
pub(super) fn exit_byte(status: i64) -> i32 {
    i32::from(status.to_le_bytes()[0])
}

fn loop_jump(
    shell: &mut Shell,
    args: &[String],
    flow: fn(usize) -> Flow,
) -> Result<i32, ShellError> {
    if shell.loop_depth == 0 {
        return Err(usage(format!("{}: not in a loop", args[0])));
    }
    let levels = count(args, 1)?.min(shell.loop_depth);
    shell.flow = Some(flow(levels));
    Ok(0)
}

/// `break [n]`
pub fn break_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    loop_jump(shell, args, Flow::Break)
}

/// `continue [n]`
pub fn continue_(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    loop_jump(shell, args, Flow::Continue)
}

/// `local name[=value]...`: variables restored when the function returns.
pub fn local(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if shell.local_frames.is_empty() {
        return Err(usage("local: not in a function"));
    }
    // `local -n ref=$1`, `local -a list`: `declare`, which is local here.
    let flagged = args
        .get(1)
        .is_some_and(|arg| arg.len() > 1 && arg.starts_with(['-', '+']));
    if flagged {
        return super::declare::declare(shell, args, io);
    }
    for arg in &args[1..] {
        let (name, value, append) = crate::exec::split_declaration(arg);
        // `local -`: the `set` options come back with the function's end.
        if name == "-" {
            let depth = shell.local_frames.len();
            if shell.local_options.last().is_none_or(|(at, _)| *at < depth) {
                shell.local_options.push((depth, shell.options));
            }
            continue;
        }
        if shell.vars.is_readonly(name) {
            return Err(usage(format!("local: {name}: readonly variable")));
        }
        // `local x` is local but unset; again, it keeps what it holds.
        let Some(frame) = shell.local_frames.last_mut() else {
            break;
        };
        let declared = frame.iter().any(|(saved, _)| saved == name);
        if !declared {
            let previous = shell.vars.unset(name);
            frame.push((name.to_owned(), previous));
        }
        if let Some(value) = value {
            let mut text = match append {
                true => shell.var(name).unwrap_or_default(),
                false => String::new(),
            };
            text.push_str(value);
            shell.vars.unset(name);
            shell.vars.set(name, &text);
        }
    }
    Ok(0)
}

/// `shift [n]`: drops the first `n` positional parameters.
pub fn shift(shell: &mut Shell, args: &[String], _: &mut StdIo) -> Result<i32, ShellError> {
    let n = count(args, 1)?;
    if n > shell.positional.len() {
        return Ok(1);
    }
    shell.positional.drain(..n);
    Ok(0)
}

/// The descriptor `read` and `mapfile` take their input from.
fn input_descriptor(from_fd: Option<&std::fs::File>, io: &StdIo) -> std::os::fd::RawFd {
    use std::os::fd::AsRawFd;
    match (from_fd, &io.streams.0[0]) {
        (Some(file), _) => file.as_raw_fd(),
        (None, crate::exec::redirect::Io::Fd(fd)) => fd.as_raw_fd(),
        (None, crate::exec::redirect::Io::Inherit) => 0,
    }
}

fn lseek(fd: std::os::fd::RawFd, offset: i64) -> nix::Result<i64> {
    // SAFETY: borrowed for this call only; `fd` stays open meanwhile.
    let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    nix::unistd::lseek(borrowed, offset, nix::unistd::Whence::SeekCur)
}

/// A regular file that lets the reader go back: what was read past the
/// line can be given back. Never a pipe or a terminal.
fn seekable_file(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: as in `lseek`.
    let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
    nix::sys::stat::fstat(borrowed)
        .is_ok_and(|stat| stat.st_mode & nix::libc::S_IFMT == nix::libc::S_IFREG)
        && lseek(fd, 0).is_ok()
}

/// Reads a file a block at a time and, on drop, moves its offset back to
/// just after what was taken, so the next command starts there.
struct Lookahead<'a> {
    input: std::io::BufReader<&'a mut dyn Read>,
    fd: std::os::fd::RawFd,
}

impl Read for Lookahead<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl Drop for Lookahead<'_> {
    fn drop(&mut self) {
        let unused = self.input.buffer().len();
        if let Ok(unused @ 1..) = i64::try_from(unused) {
            // Nothing else to do if it fails: the bytes cannot be returned.
            let _ = lseek(self.fd, -unused);
        }
    }
}

/// Runs `run` on `input`, read in blocks when `fd` is a [`seekable_file`].
fn in_blocks<T>(
    input: &mut dyn Read,
    fd: std::os::fd::RawFd,
    run: impl FnOnce(&mut dyn Read) -> T,
) -> T {
    if !seekable_file(fd) {
        return run(input);
    }
    let input = std::io::BufReader::with_capacity(4096, input);
    run(&mut Lookahead { input, fd })
}

/// Reads one line, a byte at a time: whatever follows the newline stays in
/// the stream for the next command (`while read line`). `None` at end of
/// input with nothing read.
pub fn read_line(input: &mut dyn Read, delimiter: u8) -> std::io::Result<Option<Vec<u8>>> {
    Ok(read_record(input, delimiter)?.map(|(line, _)| line))
}

/// [`read_line`], and whether the delimiter ended it (not the input).
fn read_record(input: &mut dyn Read, delimiter: u8) -> std::io::Result<Option<(Vec<u8>, bool)>> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    loop {
        match input.read(&mut byte) {
            Ok(0) => return Ok((!line.is_empty()).then_some((line, false))),
            Ok(_) if byte[0] == delimiter => return Ok(Some((line, true))),
            // No NUL in a variable: a program would refuse it.
            Ok(_) if byte[0] == 0 => {}
            Ok(_) => line.push(byte[0]),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// When `read` stops besides the delimiter: `-n` / `-N` characters and
/// `-t` seconds.
struct Limits {
    delimiter: u8,
    count: Option<usize>,
    /// `-N`: the delimiter is just another character.
    exact: bool,
    /// `-r`: a backslash is a character like any other.
    raw: bool,
    deadline: Option<std::time::Instant>,
    /// The input's descriptor, to wait on with a deadline.
    fd: std::os::fd::RawFd,
}

enum ReadEnd {
    Line(Vec<u8>),
    Eof(Vec<u8>),
    Timeout(Vec<u8>),
}

/// Whether `fd` has input within `wait`.
fn ready(fd: std::os::fd::RawFd, wait: std::time::Duration) -> bool {
    let mut poll = nix::libc::pollfd {
        fd,
        events: nix::libc::POLLIN,
        revents: 0,
    };
    let millis = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
    // SAFETY: one pollfd that lives for the whole call.
    unsafe { nix::libc::poll(&mut poll, 1, millis) > 0 }
}

/// Bytes a UTF-8 character starting with `lead` takes.
fn char_width(lead: u8) -> usize {
    match lead.leading_ones() {
        0 => 1,
        ones => ones as usize,
    }
}

/// Reads up to the delimiter, `count` characters or the deadline, asking
/// `input` for a byte at a time (the rest stays in the stream).
fn read_limited(input: &mut dyn Read, limits: &Limits) -> std::io::Result<ReadEnd> {
    let mut line = Vec::new();
    let (mut chars, mut pending) = (0usize, 0usize);
    let mut escaped = false;
    let mut byte = [0u8];
    loop {
        if limits.count.is_some_and(|count| chars >= count) && pending == 0 {
            return Ok(ReadEnd::Line(line));
        }
        if let Some(deadline) = limits.deadline {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if !ready(limits.fd, left) {
                return Ok(ReadEnd::Timeout(line));
            }
        }
        match input.read(&mut byte) {
            Ok(0) => return Ok(ReadEnd::Eof(line)),
            // Backslash-newline joins the two lines: both go.
            Ok(_) if escaped && byte[0] == b'\n' => {
                escaped = false;
                line.pop();
            }
            Ok(_) if byte[0] == limits.delimiter && !limits.exact && !escaped => {
                return Ok(ReadEnd::Line(line));
            }
            Ok(_) if byte[0] == 0 => {}
            // The backslash is not one of the characters `-n` counts.
            Ok(_) if byte[0] == b'\\' && !limits.raw && !escaped => {
                escaped = true;
                line.push(byte[0]);
            }
            Ok(_) => {
                escaped = false;
                line.push(byte[0]);
                pending = match byte[0] & 0xC0 == 0x80 {
                    true => pending.saturating_sub(1),
                    false => char_width(byte[0]) - 1,
                };
                if pending == 0 {
                    chars += 1;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Puts a terminal in character mode (`-n`, `-N`) and/or without echo
/// (`-s`) while `read` runs; the settings come back on drop.
pub(crate) struct TerminalMode {
    fd: std::os::fd::RawFd,
    saved: Option<nix::sys::termios::Termios>,
}

impl TerminalMode {
    pub(crate) fn new(fd: std::os::fd::RawFd, by_char: bool, silent: bool) -> Self {
        use nix::sys::termios::{
            LocalFlags, SetArg, SpecialCharacterIndices, tcgetattr, tcsetattr,
        };
        let mut mode = TerminalMode { fd, saved: None };
        if !by_char && !silent {
            return mode;
        }
        // SAFETY: borrowed only for these calls; `fd` stays open meanwhile.
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) };
        let Ok(saved) = tcgetattr(borrowed) else {
            return mode;
        };
        let mut changed = saved.clone();
        if by_char {
            changed.local_flags.remove(LocalFlags::ICANON);
            changed.control_chars[SpecialCharacterIndices::VMIN as usize] = 1;
            changed.control_chars[SpecialCharacterIndices::VTIME as usize] = 0;
        }
        if silent {
            changed.local_flags.remove(LocalFlags::ECHO);
        }
        if tcsetattr(borrowed, SetArg::TCSANOW, &changed).is_ok() {
            mode.saved = Some(saved);
        }
        mode
    }
}

impl Drop for TerminalMode {
    fn drop(&mut self) {
        let Some(saved) = &self.saved else {
            return;
        };
        // SAFETY: as in `new`.
        let borrowed = unsafe { std::os::fd::BorrowedFd::borrow_raw(self.fd) };
        let _ = nix::sys::termios::tcsetattr(borrowed, nix::sys::termios::SetArg::TCSANOW, saved);
    }
}

/// `read -t` ran out of time: 128 + SIGALRM, as other shells report it.
const STATUS_TIMEOUT: i32 = 142;

/// Splits `line` on the characters of `ifs` into at most `max` fields; the
/// last one keeps the rest of the line. Whitespace separators around a
/// field are dropped, other separators end a field each (`a::b`). A
/// character marked `true` was escaped: never a separator.
fn split_fields(line: &[(char, bool)], ifs: &str, max: usize) -> Vec<String> {
    let separator = |&(c, escaped): &(char, bool)| !escaped && ifs.contains(c);
    let blank = |item: &(char, bool)| separator(item) && item.0.is_whitespace();
    let skip = |mut rest: &[(char, bool)]| {
        while let Some((_, tail)) = rest.split_first().filter(|(first, _)| blank(first)) {
            rest = tail;
        }
        rest.to_vec()
    };
    let text = |items: &[(char, bool)]| items.iter().map(|(c, _)| *c).collect::<String>();
    let mut rest = skip(line);
    let mut fields = Vec::new();
    while fields.len() + 1 < max {
        let Some(end) = rest.iter().position(separator) else {
            break;
        };
        fields.push(text(&rest[..end]));
        rest = skip(&rest[end..]);
        if rest.first().is_some_and(separator) {
            rest = skip(&rest[1..]);
        }
    }
    let end = rest
        .iter()
        .rposition(|item| !blank(item))
        .map_or(0, |at| at + 1);
    if end > 0 || fields.len() + 1 == max {
        fields.push(text(&rest[..end]));
    }
    fields
}

/// `mapfile [-t] [name]` / `readarray`: every line of the input into an
/// array (`MAPFILE` by default); `-t` drops the newlines.
/// `mapfile [-t] [-d c] [-s skip] [-n max] [-O origin] [-u fd]
/// [-C callback [-c every]] [name]`: reads lines into an array.
pub fn mapfile(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut trim = false;
    let mut name = "MAPFILE";
    let mut delimiter = b'\n';
    let (mut skip, mut max, mut origin) = (0usize, 0usize, None::<usize>);
    let mut input_fd: Option<String> = None;
    let mut callback: Option<String> = None;
    let mut every = 5000usize;
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let Some(flags) = arg.strip_prefix('-').filter(|flags| !flags.is_empty()) else {
            name = arg;
            continue;
        };
        let number = |text: &str| {
            text.parse::<usize>()
                .map_err(|_| usage(format!("{}: {text}: invalid number", args[0])))
        };
        // Letters may be bundled (`-tn5`); one that takes a value takes
        // the rest of the word, or the next one.
        for (at, flag) in flags.char_indices() {
            if flag == 't' {
                trim = true;
                continue;
            }
            if !"dsnOuCc".contains(flag) {
                let message = format!("{}: -{flag}: unsupported option", args[0]);
                return Err(usage(message));
            }
            let value = match &flags[at + 1..] {
                "" => rest
                    .next()
                    .map(String::as_str)
                    .ok_or_else(|| usage(format!("{}: -{flag}: missing value", args[0])))?,
                attached => attached,
            };
            match flag {
                // `-d ''` splits on NUL bytes (`find -print0`).
                'd' => delimiter = value.bytes().next().unwrap_or(0),
                's' => skip = number(value)?,
                'n' => max = number(value)?,
                'O' => origin = Some(number(value)?),
                'u' => input_fd = Some(value.to_owned()),
                'C' => callback = Some(value.to_owned()),
                _ => every = number(value)?.max(1),
            }
            break;
        }
    }
    if shell.vars.is_readonly(name) {
        let message = format!("{}: {name}: readonly variable", args[0]);
        return Err(ShellError::new(crate::exec::VAR_READONLY, message));
    }
    let mut from_fd = input_fd
        .map(|text| input_from_fd(shell, io, &text, args[0].as_str()))
        .transpose()?;
    let fd = input_descriptor(from_fd.as_ref(), io);
    let input: &mut dyn Read = match from_fd.as_mut() {
        Some(file) => file,
        None => &mut *io.stdin,
    };
    let start = origin.unwrap_or(0);
    if origin.is_none() {
        shell.vars.set_list(name, Vec::new(), false);
    }
    let mut stored = 0usize;
    let mut seen = 0usize;
    let mut lines = |input: &mut dyn Read| -> Result<(), ShellError> {
        while max == 0 || stored < max {
            let Some((line, ended)) = read_record(input, delimiter).map_err(super::io_error)?
            else {
                break;
            };
            seen += 1;
            if seen <= skip {
                continue;
            }
            let mut line = crate::bytes::decode_vec(line);
            if !trim && ended {
                line.push(char::from(delimiter));
            }
            let index = start + stored;
            stored += 1;
            if let Some(callback) = &callback
                && stored.is_multiple_of(every)
            {
                let call = format!("{callback} {index} {}", super::quote(&line));
                crate::exec::run_line(shell, &call);
            }
            shell.vars.set_element(name, &index.to_string(), &line);
        }
        Ok(())
    };
    // A `-C` callback may read the same input, or point it elsewhere:
    // then nothing is read ahead.
    match callback {
        None => in_blocks(input, fd, lines)?,
        Some(_) => lines(input)?,
    }
    Ok(0)
}

/// `-u fd` of `read` and `mapfile`: a copy of the descriptor the shell
/// knows as `text` (`exec 3<file`, a coproc, or 0 to 2).
pub(crate) fn input_from_fd(
    shell: &Shell,
    io: &StdIo,
    text: &str,
    builtin: &str,
) -> Result<std::fs::File, ShellError> {
    use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
    let bad = || usage(format!("{builtin}: {text}: invalid file descriptor"));
    let number = text.parse::<i32>().map_err(|_| bad())?;
    let raw = match number {
        0..=2 => match &io.streams.0[number as usize] {
            crate::exec::redirect::Io::Fd(fd) => fd.as_raw_fd(),
            crate::exec::redirect::Io::Inherit => number,
        },
        _ => match (io.streams.1.get(&number), shell.fds.get(&number)) {
            (Some(Some(fd)), _) => fd.as_raw_fd(),
            (_, Some(fd)) => fd.as_fd().as_raw_fd(),
            _ => return Err(bad()),
        },
    };
    // SAFETY: `raw` is open for the whole call: it belongs to the shell or
    // to this command's streams, both alive until the builtin returns.
    let borrowed = unsafe { BorrowedFd::borrow_raw(raw) };
    let owned = borrowed.try_clone_to_owned().map_err(|_| bad())?;
    Ok(std::fs::File::from(owned))
}

/// `read -e`: one line from the shell's editor, starting with `initial`.
pub(crate) fn edit_line(prompt: &str, initial: &str) -> Option<String> {
    struct Plain<'a>(&'a str);
    impl reedline::Prompt for Plain<'_> {
        fn render_prompt_left(&self) -> std::borrow::Cow<'_, str> {
            std::borrow::Cow::Borrowed(self.0)
        }
        fn render_prompt_right(&self) -> std::borrow::Cow<'_, str> {
            std::borrow::Cow::Borrowed("")
        }
        fn render_prompt_indicator(
            &self,
            _: reedline::PromptEditMode,
        ) -> std::borrow::Cow<'_, str> {
            std::borrow::Cow::Borrowed("")
        }
        fn render_prompt_multiline_indicator(&self) -> std::borrow::Cow<'_, str> {
            std::borrow::Cow::Borrowed("")
        }
        fn render_prompt_history_search_indicator(
            &self,
            _: reedline::PromptHistorySearch,
        ) -> std::borrow::Cow<'_, str> {
            std::borrow::Cow::Borrowed("")
        }
    }
    let mut editor = reedline::Reedline::create();
    if !initial.is_empty() {
        editor.run_edit_commands(&[reedline::EditCommand::InsertString(initial.to_owned())]);
    }
    match editor.read_line(&Plain(prompt)) {
        Ok(reedline::Signal::Success(line)) => Some(line),
        _ => None,
    }
}

/// The characters of `line`, each marked when a backslash escaped it:
/// without `-r`, `\x` is a literal `x`.
fn unescape(line: &str, raw: bool) -> Vec<(char, bool)> {
    let mut text = Vec::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !raw => text.extend(chars.next().map(|c| (c, true))),
            _ => text.push((c, false)),
        }
    }
    text
}

/// `read [-rs] [-a name] [-d c] [-n n | -N n] [-p prompt] [-t secs]
/// [name...]`: splits a line on whitespace; the last name gets the rest.
/// Without names the line goes to `REPLY`. Status 1 at end of input, 142
/// when `-t` runs out (what was typed is kept).
pub fn read(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut raw = false;
    let mut silent = false;
    let mut array: Option<&str> = None;
    let mut delimiter = b'\n';
    let mut count: Option<usize> = None;
    let mut exact = false;
    let mut timeout: Option<std::time::Duration> = None;
    let mut names: Vec<&str> = Vec::new();
    let mut prompt: Option<&str> = None;
    let mut input_fd: Option<&str> = None;
    let mut use_editor = false;
    let mut initial = "";
    let mut rest = args[1..].iter();
    while let Some(arg) = rest.next() {
        let Some(flags) = arg
            .strip_prefix('-')
            .filter(|f| !f.is_empty() && names.is_empty())
        else {
            names.push(arg);
            continue;
        };
        for (index, flag) in flags.char_indices() {
            // `-a name`, `-p prompt`, `-d x`: the value is the rest of this
            // argument or the next one.
            let attached = &flags[index + flag.len_utf8()..];
            let mut value = || match attached.is_empty() {
                true => rest
                    .next()
                    .map(String::as_str)
                    .ok_or_else(|| usage(format!("read: -{flag}: missing value"))),
                false => Ok(attached),
            };
            match flag {
                'r' => raw = true,
                's' => silent = true,
                'e' => use_editor = true,
                'i' => {
                    initial = value()?;
                    break;
                }
                'u' => {
                    input_fd = Some(value()?);
                    break;
                }
                'n' | 'N' => {
                    let text = value()?;
                    let number = text
                        .parse::<usize>()
                        .map_err(|_| usage(format!("read: {text}: invalid number")))?;
                    count = Some(number);
                    exact = flag == 'N';
                    break;
                }
                't' => {
                    let text = value()?;
                    // Negative, not finite, or past what the clock holds.
                    let wait = text
                        .parse::<f64>()
                        .ok()
                        .and_then(|s| std::time::Duration::try_from_secs_f64(s).ok())
                        .filter(|wait| std::time::Instant::now().checked_add(*wait).is_some())
                        .ok_or_else(|| {
                            usage(format!("read: {text}: invalid timeout specification"))
                        })?;
                    timeout = Some(wait);
                    break;
                }
                'a' => {
                    array = Some(value()?);
                    break;
                }
                'p' => {
                    prompt = Some(value()?);
                    break;
                }
                'd' => {
                    delimiter = value()?.bytes().next().unwrap_or(0);
                    break;
                }
                other => return Err(usage(format!("read: -{other}: unsupported option"))),
            }
        }
    }
    let mut from_fd = input_fd
        .map(|text| input_from_fd(shell, io, text, "read"))
        .transpose()?;
    let fd = input_descriptor(from_fd.as_ref(), io);
    let terminal =
        nix::unistd::isatty(unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }).unwrap_or(false);
    // `-e` on a terminal: the line editor, with `-i` text already typed.
    let edited = match use_editor && terminal {
        true => Some(edit_line(prompt.unwrap_or(""), initial)),
        false => None,
    };
    if edited.is_none()
        && let Some(prompt) = prompt
        && io.tty()
    {
        io.stderr
            .write_all(prompt.as_bytes())
            .map_err(super::io_error)?;
    }
    // `-t 0`: only whether input is waiting.
    if timeout == Some(std::time::Duration::ZERO) {
        return Ok(i32::from(!ready(fd, std::time::Duration::ZERO)));
    }
    let limits = Limits {
        delimiter,
        count,
        exact,
        raw,
        deadline: timeout.and_then(|wait| std::time::Instant::now().checked_add(wait)),
        fd,
    };
    let end = match edited {
        Some(Some(line)) => Ok(ReadEnd::Line(line.into_bytes())),
        Some(None) => Ok(ReadEnd::Eof(Vec::new())),
        None => {
            let mode = TerminalMode::new(fd, count.is_some(), silent);
            let input: &mut dyn Read = match from_fd.as_mut() {
                Some(file) => file,
                None => &mut *io.stdin,
            };
            let end = in_blocks(input, fd, |input| read_limited(input, &limits));
            drop(mode);
            end.map_err(super::io_error)
        }
    };
    let (line, status) = match end? {
        ReadEnd::Line(line) => (Some(line), 0),
        // No delimiter: the names are set, the status says so.
        ReadEnd::Eof(line) => ((!line.is_empty()).then_some(line), 1),
        ReadEnd::Timeout(line) => (Some(line), STATUS_TIMEOUT),
    };
    let Some(line) = line else {
        for name in &names {
            store(shell, name, "");
        }
        if let Some(array) = array {
            shell.vars.set_list(array, Vec::new(), false);
        }
        return Ok(1);
    };
    let line = crate::bytes::decode_vec(line);
    let line = line.strip_suffix('\r').unwrap_or(&line);
    let line = unescape(line, raw);
    let whole = || line.iter().map(|(c, _)| *c).collect::<String>();
    let ifs = shell.var("IFS").unwrap_or_else(|| " \t\n".to_owned());
    if let Some(array) = array {
        let items = split_fields(&line, &ifs, usize::MAX)
            .into_iter()
            .map(|field| (None, field))
            .collect();
        shell.vars.set_list(array, items, false);
        return Ok(status);
    }
    if names.is_empty() {
        store(shell, "REPLY", &whole());
        return Ok(status);
    }
    let mut fields = split_fields(&line, &ifs, names.len()).into_iter();
    for name in &names {
        store(shell, name, &fields.next().unwrap_or_default());
    }
    Ok(status)
}

/// A variable `read` fills, exported under `set -a`.
fn store(shell: &mut Shell, name: &str, value: &str) {
    shell.vars.set(name, value);
    crate::exec::export_if_all(shell, name);
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::io::Seek;
    use std::os::fd::AsRawFd;

    #[test]
    fn a_file_read_in_blocks_ends_after_what_was_taken() {
        let dir = crate::fsx::private_temp_dir("hzksh-readblk").unwrap();
        let path = dir.join("f");
        let long = "x".repeat(5000);
        std::fs::write(&path, format!("one\n{long}\nlast")).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let fd = file.as_raw_fd();
        assert!(seekable_file(fd));
        let line = in_blocks(&mut file, fd, |input| read_line(input, b'\n')).unwrap();
        assert_eq!(line.unwrap(), b"one");
        assert_eq!(file.stream_position().unwrap(), 4);
        let line = in_blocks(&mut file, fd, |input| read_line(input, b'\n')).unwrap();
        assert_eq!(line.unwrap(), long.as_bytes());
        assert_eq!(file.stream_position().unwrap(), 5005);
        let (reader, _writer) = nix::unistd::pipe().unwrap();
        assert!(!seekable_file(reader.as_raw_fd()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
