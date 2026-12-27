//! The package providing a command, asked to the package tools of
//! distributions without the Debian helper. Only their local indexes are
//! read, each under a short timeout.

use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_millis(1500);

struct Tool {
    program: &'static str,
    /// Its arguments; `{}` is the command looked for.
    args: &'static [&'static str],
    /// The package named in its output.
    package: fn(&str, &str) -> Option<String>,
    install: &'static str,
    /// Installing changes the system: it needs sudo or doas.
    root: bool,
}

const TOOLS: [Tool; 5] = [
    Tool {
        program: "apk",
        args: &["search", "-x", "cmd:{}"],
        package: apk,
        install: "apk add",
        root: true,
    },
    Tool {
        program: "pkgfile",
        args: &["-b", "{}"],
        package: pkgfile,
        install: "pacman -S",
        root: true,
    },
    Tool {
        program: "dnf",
        // `-C`: the cached metadata only, never the network.
        args: &["-C", "-q", "provides", "*/bin/{}"],
        package: dnf,
        install: "dnf install",
        root: true,
    },
    Tool {
        program: "cnf",
        args: &["{}"],
        package: zypper,
        install: "zypper install",
        root: true,
    },
    Tool {
        program: "nix-locate",
        args: &["--whole-name", "--at-root", "--top-level", "/bin/{}"],
        package: nix,
        install: "nix profile install",
        root: false,
    },
];

/// `htop-3.3.0-r0`: the name before the version and release.
fn without_version(full: &str) -> Option<String> {
    let name = full.rsplitn(3, '-').nth(2)?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn apk(out: &str, _: &str) -> Option<String> {
    out.split_whitespace().find_map(without_version)
}

fn pkgfile(out: &str, _: &str) -> Option<String> {
    let line = out.lines().next()?.trim();
    let name = line.rsplit_once('/').map_or(line, |(_, name)| name);
    (!name.is_empty() && !name.contains(' ')).then(|| name.to_owned())
}

/// `htop-3.3.0-1.fc41.x86_64 : Interactive process viewer`
fn dnf(out: &str, _: &str) -> Option<String> {
    out.lines()
        .filter_map(|line| line.split_once(" : "))
        .map(|(package, _)| package.trim())
        .find(|package| !package.contains(char::is_whitespace) && package.contains('.'))
        .and_then(without_version)
}

fn zypper(out: &str, _: &str) -> Option<String> {
    out.lines()
        .find_map(|line| line.split_once("zypper install "))
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .map(str::to_owned)
}

/// `htop.out   1,234 x /nix/store/...`; `(attr)` lines are not top level.
fn nix(out: &str, _: &str) -> Option<String> {
    let attr = out
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .find(|attr| !attr.starts_with('('))?;
    let attr = attr.strip_suffix(".out").unwrap_or(attr);
    Some(format!("nixpkgs#{attr}"))
}

/// The program `name` in the folders of `path`.
fn find(name: &str, path: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
}

/// What `program` printed (stdout then stderr), killed after `timeout`.
fn output(program: &PathBuf, args: &[String], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    // Read on threads: a full pipe would stall the program.
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [
        child.stdout.take().map(|p| Box::new(p) as _),
        child.stderr.take().map(|p| Box::new(p) as _),
    ];
    let pipes = pipes.map(|pipe| {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            let _ = sender.send(text);
        });
        receiver
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let texts = pipes.map(|pipe| {
        pipe.recv_timeout(Duration::from_millis(200))
            .unwrap_or_default()
    });
    Some(texts.join("\n"))
}

/// `sudo ` or `doas `, whichever is installed; nothing for root.
fn elevator(path: &str) -> &'static str {
    if std::fs::metadata("/proc/self").is_ok_and(|me| me.uid() == 0) {
        return "";
    }
    match find("sudo", path).is_none() && find("doas", path).is_some() {
        true => "doas ",
        false => "sudo ",
    }
}

/// The command that installs what provides `name`, from the first tool
/// installed that knows it.
pub fn install_line(name: &str, path: &str, timeout: Duration) -> Option<String> {
    // The name goes into a glob and after options: plain names only.
    let plain = !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.+".contains(c));
    if !plain {
        return None;
    }
    TOOLS.iter().find_map(|tool| {
        let program = find(tool.program, path)?;
        let args: Vec<String> = tool.args.iter().map(|a| a.replace("{}", name)).collect();
        let package = (tool.package)(&output(&program, &args, timeout)?, name)?;
        let elevator = if tool.root { elevator(path) } else { "" };
        Some(format!("{elevator}{} {package}", tool.install))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder holding a fake `program` running `script`.
    fn fake(test: &str, program: &str, script: &str) -> hzksh_testdir::TempDir {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-cnf-{test}-{program}-{}", std::process::id())),
        );
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(program);
        std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        dir
    }

    #[test]
    fn each_tool_names_its_package() {
        let cases = [
            ("apk", "echo htop-3.3.0-r0", "apk add htop"),
            ("pkgfile", "echo extra/htop", "pacman -S htop"),
            (
                "dnf",
                "echo 'htop-0:3.3.0-1.fc41.x86_64 : Process viewer'; echo 'Repo : fedora'",
                "dnf install htop",
            ),
            (
                "cnf",
                "echo \"The program 'htop' can be installed:\" >&2; echo '    sudo zypper install htop' >&2",
                "zypper install htop",
            ),
            (
                "nix-locate",
                "echo '(x.out) 1 x /nix/a'; echo 'htop.out  1 x /nix/b/bin/htop'",
                "nix profile install nixpkgs#htop",
            ),
        ];
        for (program, script, expected) in cases {
            let dir = fake("named", program, script);
            let line = install_line("htop", dir.to_str().unwrap(), Duration::from_secs(5)).unwrap();
            let root = program != "nix-locate";
            let prefix = if root { elevator("") } else { "" };
            assert_eq!(line, format!("{prefix}{expected}"), "{program}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn slow_missing_or_odd_names_give_nothing() {
        let dir = fake("slow", "dnf", "exec sleep 10");
        let path = dir.to_str().unwrap();
        let started = Instant::now();
        assert_eq!(install_line("htop", path, Duration::from_millis(200)), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(install_line("*", path, TIMEOUT), None);
        assert_eq!(install_line("-x", path, TIMEOUT), None);
        assert_eq!(install_line("htop", "", TIMEOUT), None);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
