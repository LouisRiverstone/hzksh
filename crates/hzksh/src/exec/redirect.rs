//! File descriptors of a command: inherited, pipes, or redirected files.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::IsTerminal;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::process::Stdio;

use crate::ShellError;
use crate::bytes::RawOut;
use crate::parse::ast::RedirectKind;

pub const REDIRECT_OPEN_FAILED: &str = "REDIRECT_OPEN_FAILED";
pub const REDIRECT_BAD_FD: &str = "REDIRECT_BAD_FD";
pub const REDIRECT_CLOBBER: &str = "REDIRECT_CLOBBER";

/// One standard stream of a command.
#[derive(Debug)]
pub enum Io {
    /// Same as the shell's own stream.
    Inherit,
    Fd(OwnedFd),
}

fn shell_fd(fd: usize) -> io::Result<OwnedFd> {
    match fd {
        0 => io::stdin().as_fd().try_clone_to_owned(),
        1 => io::stdout().as_fd().try_clone_to_owned(),
        _ => io::stderr().as_fd().try_clone_to_owned(),
    }
}

impl Io {
    pub fn try_clone(&self) -> io::Result<Io> {
        match self {
            Io::Inherit => Ok(Io::Inherit),
            Io::Fd(fd) => fd.try_clone().map(Io::Fd),
        }
    }

    /// An owned descriptor for this stream (`fd` names the shell stream an
    /// `Inherit` refers to).
    fn to_owned_fd(&self, fd: usize) -> io::Result<OwnedFd> {
        match self {
            Io::Inherit => shell_fd(fd),
            Io::Fd(owned) => owned.try_clone(),
        }
    }

    pub fn into_stdio(self) -> Stdio {
        match self {
            Io::Inherit => Stdio::inherit(),
            Io::Fd(fd) => Stdio::from(fd),
        }
    }
}

/// Descriptors 3 and up of a command: `Some` open, `None` closed
/// (`3>&-`). A number not in the map is the shell's own, if it has one.
pub type ExtraFds = BTreeMap<i32, Option<OwnedFd>>;

/// The shell's own descriptors 3 and up, opened with `exec 3>file`. Kept
/// here, at whatever number the system gave, instead of on fd 3 itself:
/// the shell's own files (terminal, history) may already use that number.
/// Programs get them at their number when they start.
pub type ShellFds = BTreeMap<i32, OwnedFd>;

/// The streams of a command, before it is started.
#[derive(Debug)]
pub struct Streams(pub [Io; 3], pub ExtraFds);

fn bad_fd(fd: impl std::fmt::Display) -> ShellError {
    ShellError::new(REDIRECT_BAD_FD, format!("{fd}: bad file descriptor"))
}

/// The fd a redirection uses: `fd` itself, or for `{name}>file` the lowest
/// from 10 up that is free, stored in `$name`. `{name}>&-` closes the fd
/// whose number `$name` holds.
pub fn named_fd(
    shell: &mut crate::shell::Shell,
    streams: &Streams,
    fd: i32,
    kind: RedirectKind,
    target: &str,
    var: Option<&str>,
) -> i32 {
    let Some(name) = var else {
        return fd;
    };
    if kind == RedirectKind::Duplicate && target == "-" {
        return shell
            .vars
            .get(name)
            .and_then(|value| value.parse().ok())
            .unwrap_or(-1);
    }
    let free = (10..)
        .find(|n| !shell.fds.contains_key(n) && !streams.1.contains_key(n))
        .unwrap_or(10);
    shell.vars.set(name, &free.to_string());
    free
}

impl Streams {
    pub fn inherit() -> Self {
        Streams([Io::Inherit, Io::Inherit, Io::Inherit], ExtraFds::new())
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        let [a, b, c] = &self.0;
        let mut extra = ExtraFds::new();
        for (number, fd) in &self.1 {
            let copy = match fd {
                Some(fd) => Some(fd.try_clone()?),
                None => None,
            };
            extra.insert(*number, copy);
        }
        Ok(Streams(
            [a.try_clone()?, b.try_clone()?, c.try_clone()?],
            extra,
        ))
    }

    /// A copy of descriptor `number` as this command sees it.
    fn descriptor(&self, number: i32, shell_fds: &ShellFds) -> Result<OwnedFd, ShellError> {
        let copy = match number {
            0..=2 => self.0[number as usize].to_owned_fd(number as usize),
            _ => match self.1.get(&number) {
                Some(Some(fd)) => fd.try_clone(),
                Some(None) => return Err(bad_fd(number)),
                None => match shell_fds.get(&number) {
                    Some(fd) => fd.try_clone(),
                    None => return Err(bad_fd(number)),
                },
            },
        };
        copy.map_err(|_| bad_fd(number))
    }

    fn set(&mut self, number: i32, fd: OwnedFd) {
        match number {
            0..=2 => self.0[number as usize] = Io::Fd(fd),
            _ => {
                self.1.insert(number, Some(fd));
            }
        }
    }

    /// `N>&-`. The standard streams become `/dev/null` rather than closed:
    /// a program would otherwise reuse their number for its next file.
    fn close(&mut self, number: i32) -> Result<(), ShellError> {
        if number > 2 {
            self.1.insert(number, None);
            return Ok(());
        }
        let null = OpenOptions::new()
            .read(number == 0)
            .write(number != 0)
            .open("/dev/null")
            .map_err(|_| bad_fd(number))?;
        self.set(number, null.into());
        Ok(())
    }

    /// The descriptors 3 and up a program gets: the shell's own, then the
    /// command's redirections over them. The raw numbers stay valid while
    /// `self` and `shell_fds` live.
    pub fn child_fds(&self, shell_fds: &ShellFds) -> Vec<(i32, Option<RawFd>)> {
        let mut fds: BTreeMap<i32, Option<RawFd>> = shell_fds
            .iter()
            .map(|(number, fd)| (*number, Some(fd.as_raw_fd())))
            .collect();
        for (number, fd) in &self.1 {
            fds.insert(*number, fd.as_ref().map(AsRawFd::as_raw_fd));
        }
        fds.into_iter().collect()
    }

    /// Applies one redirection whose target word is already expanded.
    /// With `noclobber` (`set -C`), `>` refuses to overwrite an existing
    /// file; `>|` still does.
    pub fn apply(
        &mut self,
        fd: i32,
        kind: RedirectKind,
        target: &str,
        cwd: &Path,
        noclobber: bool,
        shell_fds: &ShellFds,
    ) -> Result<(), ShellError> {
        if fd < 0 {
            return Err(bad_fd(fd));
        }
        let open_error =
            |error: io::Error| ShellError::new(REDIRECT_OPEN_FAILED, format!("{target}: {error}"));
        let path = cwd.join(crate::bytes::path(target));
        // `>& file` is `&> file`; a number or `-` there names a descriptor.
        let names_fd = target
            .trim_end_matches('-')
            .chars()
            .all(|c| c.is_ascii_digit());
        let kind = match kind {
            RedirectKind::Duplicate if fd == 1 && target != "-" && !names_fd => {
                RedirectKind::WriteBoth
            }
            other => other,
        };
        let overwrites = matches!(kind, RedirectKind::Write | RedirectKind::WriteBoth);
        if noclobber && overwrites && path.is_file() {
            let message = format!("{target}: cannot overwrite existing file");
            return Err(ShellError::new(REDIRECT_CLOBBER, message));
        }
        match kind {
            RedirectKind::Read => {
                let file = File::open(&path).map_err(open_error)?;
                self.set(fd, file.into());
            }
            RedirectKind::ReadWrite => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&path)
                    .map_err(open_error)?;
                self.set(fd, file.into());
            }
            RedirectKind::Write | RedirectKind::Clobber | RedirectKind::Append => {
                let file =
                    open_for_write(&path, kind == RedirectKind::Append).map_err(open_error)?;
                self.set(fd, file.into());
            }
            RedirectKind::WriteBoth | RedirectKind::AppendBoth => {
                let file =
                    open_for_write(&path, kind == RedirectKind::AppendBoth).map_err(open_error)?;
                let copy = file.try_clone().map_err(open_error)?;
                self.0[1] = Io::Fd(file.into());
                self.0[2] = Io::Fd(copy.into());
            }
            RedirectKind::HereDoc | RedirectKind::HereString => {
                let mut text = target.to_owned();
                if kind == RedirectKind::HereString {
                    text.push('\n');
                }
                let reader = text_pipe(text).map_err(open_error)?;
                self.set(fd, reader);
            }
            RedirectKind::Duplicate => {
                if target == "-" {
                    return self.close(fd);
                }
                let source = target
                    .parse::<i32>()
                    .ok()
                    .filter(|s| *s >= 0)
                    .ok_or_else(|| bad_fd(target))?;
                let copy = self.descriptor(source, shell_fds)?;
                self.set(fd, copy);
            }
        }
        Ok(())
    }
}

/// What fits in a pipe before a write blocks (Linux default).
const PIPE_CAPACITY: usize = 64 * 1024;

/// A descriptor to read `text` from, for a here-document: a pipe when the
/// text fits in it, else an unlinked temporary file. No thread: the shell
/// forks, and a forked child must not inherit a writer thread's locks.
fn text_pipe(text: String) -> io::Result<OwnedFd> {
    if text.len() <= PIPE_CAPACITY {
        let (reader, mut writer) = io::pipe()?;
        writer.write_all(text.as_bytes())?;
        return Ok(reader.into());
    }
    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let count = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("hzksh-heredoc-{}-{count}", std::process::id()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    let removed = std::fs::remove_file(&path);
    file.write_all(text.as_bytes())?;
    removed?;
    io::Seek::seek(&mut file, io::SeekFrom::Start(0))?;
    Ok(file.into())
}

/// The descriptors `streams` owns (inherited streams are not its own).
pub fn raw_fds(streams: &Streams) -> Vec<RawFd> {
    let standard = streams.0.iter().filter_map(|io| match io {
        Io::Fd(fd) => Some(fd.as_raw_fd()),
        Io::Inherit => None,
    });
    let extra = streams.1.values().flatten().map(AsRawFd::as_raw_fd);
    standard.chain(extra).collect()
}

/// Gives a program its descriptors 3 and up (`fds` from
/// [`Streams::child_fds`]) right before it starts.
pub fn pass_fds(process: &mut std::process::Command, mut fds: Vec<(i32, Option<RawFd>)>) {
    use std::os::unix::process::CommandExt;
    if fds.is_empty() {
        return;
    }
    let floor = fds.iter().map(|(number, _)| *number).max().unwrap_or(0) + 1;
    // SAFETY: only fcntl, dup2 and close, which are async-signal-safe, on
    // a list built before the fork (nothing is allocated here).
    unsafe {
        process.pre_exec(move || {
            // Every source moves above the targets first, so installing one
            // cannot overwrite the source of another.
            for (_, source) in fds.iter_mut() {
                let Some(raw) = source else {
                    continue;
                };
                let moved = nix::libc::fcntl(*raw, nix::libc::F_DUPFD_CLOEXEC, floor);
                if moved < 0 {
                    return Err(io::Error::last_os_error());
                }
                *raw = moved;
            }
            for (number, source) in &fds {
                match source {
                    Some(raw) if nix::libc::dup2(*raw, *number) < 0 => {
                        return Err(io::Error::last_os_error());
                    }
                    Some(_) => {}
                    None => {
                        nix::libc::close(*number);
                    }
                }
            }
            Ok(())
        });
    }
}

fn open_for_write(path: &Path, append: bool) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .append(append)
        .truncate(!append)
        .open(path)
}

/// Streams of a builtin running inside the shell process.
/// The shell's own fd 0, read without the buffer of `io::stdin()`: what a
/// builtin does not read stays for the next command (`read` in a loop).
/// A descriptor borrowed by number. For the shell's own streams (0, 1 and 2)
/// it is used instead of `io::stdin()` / `io::stdout()` / `io::stderr()`,
/// which hold
/// process-wide locks: a subshell forked while another thread held one
/// would wait on it forever, since the owner does not exist in the child.
/// [`StdIo`] also views the descriptors its `streams` own this way.
pub struct ShellFd(pub i32);

impl ShellFd {
    fn file(&self) -> std::mem::ManuallyDrop<File> {
        use std::os::fd::FromRawFd;
        // SAFETY: 0-2 stay open for the whole life of the shell. Any other
        // number belongs to the `StdIo::streams` next to this view, which is
        // dropped after it. ManuallyDrop keeps this File from closing it.
        std::mem::ManuallyDrop::new(unsafe { File::from_raw_fd(self.0) })
    }
}

impl Read for ShellFd {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file().read(buf)
    }
}

impl Write for ShellFd {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Fields drop in this order: the views go before `streams`, which owns the
/// descriptors they use. Only `exec cmd` takes `streams` from a live `StdIo`,
/// after flushing and without writing to it again.
pub struct StdIo {
    pub stdin: Box<dyn Read>,
    pub stdout: Box<dyn Write>,
    pub stderr: Box<dyn Write>,
    /// The same streams as descriptors, for builtins that run commands
    /// (`eval`, `source`) or hand them on (`exec`).
    pub streams: Streams,
}

impl StdIo {
    pub fn from_streams(streams: Streams) -> Self {
        let view = |fd: &OwnedFd| ShellFd(fd.as_raw_fd());
        let stdin: Box<dyn Read> = match &streams.0[0] {
            Io::Inherit => Box::new(ShellFd(0)),
            Io::Fd(fd) => Box::new(view(fd)),
        };
        // Line-buffered like `io::stdout()`: a line goes out in one write,
        // and the rest when the builtin's StdIo is dropped.
        let stdout: Box<dyn Write> = match &streams.0[1] {
            Io::Inherit => Box::new(RawOut::new(io::LineWriter::new(ShellFd(1)))),
            Io::Fd(fd) => Box::new(RawOut::new(view(fd))),
        };
        let stderr: Box<dyn Write> = match &streams.0[2] {
            // Unbuffered like `io::stderr()`: `read -p` prompts show at once.
            Io::Inherit => Box::new(RawOut::new(ShellFd(2))),
            Io::Fd(fd) => Box::new(RawOut::new(view(fd))),
        };
        StdIo {
            stdin,
            stdout,
            stderr,
            streams,
        }
    }

    /// Whether stdout is a terminal (the caller also checks `NO_COLOR`).
    /// Asked only by the builtins that color, not for every command.
    pub fn tty(&self) -> bool {
        match &self.streams.0[1] {
            Io::Inherit => io::stdout().is_terminal(),
            Io::Fd(fd) => fd.is_terminal(),
        }
    }

    /// Whether stdin is a terminal: nothing was piped in.
    pub fn stdin_tty(&self) -> bool {
        match &self.streams.0[0] {
            Io::Inherit => io::stdin().is_terminal(),
            Io::Fd(fd) => fd.is_terminal(),
        }
    }

    /// Whether stderr is a terminal, for progress lines.
    pub fn stderr_tty(&self) -> bool {
        match &self.streams.0[2] {
            Io::Inherit => io::stderr().is_terminal(),
            Io::Fd(fd) => fd.is_terminal(),
        }
    }
}
