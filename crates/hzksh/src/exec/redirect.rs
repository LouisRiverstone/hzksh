//! File descriptors of a command: inherited, pipes, or redirected files.

use std::fs::{File, OpenOptions};
use std::io::IsTerminal;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::process::Stdio;

use crate::ShellError;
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

/// The three streams of a command, before it is started.
#[derive(Debug)]
pub struct Streams(pub [Io; 3]);

impl Streams {
    pub fn inherit() -> Self {
        Streams([Io::Inherit, Io::Inherit, Io::Inherit])
    }

    pub fn try_clone(&self) -> io::Result<Self> {
        let [a, b, c] = &self.0;
        Ok(Streams([a.try_clone()?, b.try_clone()?, c.try_clone()?]))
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
    ) -> Result<(), ShellError> {
        let index = usize::try_from(fd)
            .ok()
            .filter(|i| *i <= 2)
            .ok_or_else(|| ShellError::new(REDIRECT_BAD_FD, format!("unsupported fd {fd}")))?;
        let open_error =
            |error: io::Error| ShellError::new(REDIRECT_OPEN_FAILED, format!("{target}: {error}"));
        let path = cwd.join(target);
        let overwrites = matches!(kind, RedirectKind::Write | RedirectKind::WriteBoth);
        if noclobber && overwrites && path.is_file() {
            let message = format!("{target}: cannot overwrite existing file");
            return Err(ShellError::new(REDIRECT_CLOBBER, message));
        }
        match kind {
            RedirectKind::Read => {
                let file = File::open(&path).map_err(open_error)?;
                self.0[index] = Io::Fd(file.into());
            }
            RedirectKind::Write | RedirectKind::Clobber | RedirectKind::Append => {
                let file =
                    open_for_write(&path, kind == RedirectKind::Append).map_err(open_error)?;
                self.0[index] = Io::Fd(file.into());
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
                self.0[index] = Io::Fd(reader);
            }
            RedirectKind::Duplicate => {
                let source = target
                    .parse::<usize>()
                    .ok()
                    .filter(|s| *s <= 2)
                    .ok_or_else(|| {
                        ShellError::new(REDIRECT_BAD_FD, format!("bad fd for >&: {target}"))
                    })?;
                let copy = self.0[source].to_owned_fd(source).map_err(open_error)?;
                self.0[index] = Io::Fd(copy);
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
/// One of the shell's own streams (0, 1 or 2), used directly instead of
/// through `io::stdin()` / `io::stdout()` / `io::stderr()`. Those hold
/// process-wide locks: a subshell forked while another thread held one
/// would wait on it forever, since the owner does not exist in the child.
pub struct ShellFd(pub i32);

impl ShellFd {
    fn file(&self) -> std::mem::ManuallyDrop<File> {
        use std::os::fd::FromRawFd;
        // SAFETY: fds 0-2 stay open for the whole life of the shell, and
        // ManuallyDrop keeps this File from closing them.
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

pub struct StdIo {
    pub stdin: Box<dyn Read>,
    pub stdout: Box<dyn Write>,
    pub stderr: Box<dyn Write>,
    /// stdout is a terminal (the caller also checks `NO_COLOR`).
    pub tty: bool,
    /// The same streams as descriptors, for builtins that run commands
    /// (`eval`, `source`) or hand them on (`exec`).
    pub streams: Streams,
}

impl StdIo {
    pub fn from_streams(streams: Streams) -> Self {
        let copy = streams.try_clone().unwrap_or_else(|_| Streams::inherit());
        let [stdin, stdout, stderr] = streams.0;
        let stdin: Box<dyn Read> = match stdin {
            Io::Inherit => Box::new(ShellFd(0)),
            Io::Fd(fd) => Box::new(File::from(fd)),
        };
        let tty = match &stdout {
            Io::Inherit => io::stdout().is_terminal(),
            Io::Fd(fd) => fd.is_terminal(),
        };
        // Line-buffered like `io::stdout()`: a line goes out in one write,
        // and the rest when the builtin's StdIo is dropped.
        let stdout: Box<dyn Write> = match stdout {
            Io::Inherit => Box::new(io::LineWriter::new(ShellFd(1))),
            Io::Fd(fd) => Box::new(File::from(fd)),
        };
        let stderr: Box<dyn Write> = match stderr {
            // Unbuffered like `io::stderr()`: `read -p` prompts show at once.
            Io::Inherit => Box::new(ShellFd(2)),
            Io::Fd(fd) => Box::new(File::from(fd)),
        };
        StdIo {
            stdin,
            stdout,
            stderr,
            tty,
            streams: copy,
        }
    }
}
