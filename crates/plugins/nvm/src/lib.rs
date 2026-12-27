//! `nvm`: `use`, `current`, `ls` and `which` run natively (switching node is
//! a `PATH` change, no bash); anything else (`install`, `ls-remote`,
//! `alias`...) is handed to the real `nvm.sh`. The default version is put on
//! `PATH` once the rc files are read (also for `hzksh -ic`); `auto_use_nvmrc`
//! follows `.nvmrc` files.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hzksh_api::{
    Command, Hook, HookEvent, Io, Plugin, PluginConfig, PluginError, Registry, Shell, process,
};

const NVM_VERSION_NOT_FOUND: &str = "NVM_VERSION_NOT_FOUND";
/// Alias chains (`default` → `lts/*` → `lts/jod` → `v22.12.0`) end well
/// before this; a cycle does not hang the shell.
const MAX_ALIAS_DEPTH: usize = 10;

pub struct Nvm;

impl Plugin for Nvm {
    fn name(&self) -> &'static str {
        "nvm"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.command("nvm", NvmCommand);
        registry.hook(Activate {
            done: Arc::new(AtomicBool::new(false)),
            follow_nvmrc: config.bool("auto_use_nvmrc", false),
        });
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub Vec<u64>);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let parts: Option<Vec<u64>> = text
            .trim()
            .trim_start_matches('v')
            .split('.')
            .map(|p| p.parse().ok())
            .collect();
        parts.filter(|p| !p.is_empty()).map(Version)
    }

    fn name(&self) -> String {
        let parts: Vec<String> = self.0.iter().map(u64::to_string).collect();
        format!("v{}", parts.join("."))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    System,
    Node(Version),
}

pub struct NvmDir(pub PathBuf);

impl NvmDir {
    fn from_shell(shell: &dyn Shell) -> Option<Self> {
        let dir = shell
            .var("NVM_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| shell.var("HOME").map(|h| PathBuf::from(h).join(".nvm")))?;
        Some(Self(dir))
    }

    fn versions_dir(&self) -> PathBuf {
        self.0.join("versions/node")
    }

    /// Installed versions, newest first.
    pub fn installed(&self) -> Vec<Version> {
        let mut versions: Vec<Version> = std::fs::read_dir(self.versions_dir())
            .map(|dir| {
                dir.flatten()
                    .filter_map(|e| Version::parse(&e.file_name().to_string_lossy()))
                    .collect()
            })
            .unwrap_or_default();
        versions.sort_by(|a, b| b.cmp(a));
        versions
    }

    fn alias(&self, name: &str) -> Option<String> {
        if name.contains("..") {
            return None;
        }
        let text = std::fs::read_to_string(self.0.join("alias").join(name)).ok()?;
        Some(text.trim().to_owned())
    }

    /// What `spec` means here: `system`, `node`, an alias (`default`,
    /// `lts/*`, `lts/iron`) or a version prefix (`22`, `v22.1`).
    pub fn resolve(&self, spec: &str) -> Option<Target> {
        let mut spec = spec.trim().to_owned();
        for _ in 0..MAX_ALIAS_DEPTH {
            match spec.as_str() {
                "system" => return Some(Target::System),
                "node" | "stable" | "latest" => {
                    return self.installed().into_iter().next().map(Target::Node);
                }
                _ => {}
            }
            let Some(next) = self.alias(&spec) else {
                break;
            };
            spec = next;
        }
        let wanted = Version::parse(&spec)?;
        self.installed()
            .into_iter()
            .find(|v| v.0.starts_with(&wanted.0))
            .map(Target::Node)
    }

    fn bin(&self, version: &Version) -> PathBuf {
        self.versions_dir().join(version.name()).join("bin")
    }

    fn npm_version(&self, version: &Version) -> Option<String> {
        let file = self
            .versions_dir()
            .join(version.name())
            .join("lib/node_modules/npm/package.json");
        let text = std::fs::read_to_string(file).ok()?;
        let after = &text[text.find("\"version\"")? + 9..];
        let value = after
            .trim_start()
            .strip_prefix(':')?
            .trim_start()
            .strip_prefix('"')?;
        Some(value[..value.find('"')?].to_owned())
    }
}

/// `PATH` without nvm's node directories, with `bin` in front if given.
pub fn switch_path(path: &str, versions_dir: &Path, bin: Option<&Path>) -> String {
    let prefix = versions_dir.to_string_lossy();
    let kept = path
        .split(':')
        .filter(|dir| !dir.is_empty() && !dir.starts_with(prefix.as_ref()));
    let front = bin.map(|b| b.to_string_lossy().into_owned());
    front
        .into_iter()
        .chain(kept.map(str::to_owned))
        .collect::<Vec<_>>()
        .join(":")
}

fn current(shell: &dyn Shell, nvm: &NvmDir) -> Option<Version> {
    let path = shell.var("PATH")?;
    let versions = nvm.versions_dir();
    let bin = path
        .split(':')
        .find(|d| Path::new(d).starts_with(&versions))?;
    let name = Path::new(bin).strip_prefix(&versions).ok()?.iter().next()?;
    Version::parse(&name.to_string_lossy())
}

fn activate(shell: &mut dyn Shell, nvm: &NvmDir, target: &Target) {
    let path = shell.var("PATH").unwrap_or_default();
    let bin = match target {
        Target::System => None,
        Target::Node(version) => Some(nvm.bin(version)),
    };
    let new_path = switch_path(&path, &nvm.versions_dir(), bin.as_deref());
    shell.set_var("PATH", &new_path, true);
    let Target::Node(version) = target else {
        shell.unset_var("NVM_BIN");
        shell.unset_var("NVM_INC");
        return;
    };
    let base = nvm.versions_dir().join(version.name());
    shell.set_var("NVM_BIN", &base.join("bin").to_string_lossy(), true);
    shell.set_var(
        "NVM_INC",
        &base.join("include/node").to_string_lossy(),
        true,
    );
}

fn find_nvmrc(start: &Path) -> Option<String> {
    start
        .ancestors()
        .find_map(|dir| std::fs::read_to_string(dir.join(".nvmrc")).ok())
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.split('#').next()?.split_whitespace().next())
                .map(str::to_owned)
        })
}

/// The version `nvm install <args>` names, `None` when it takes `.nvmrc`'s.
fn installed_spec(args: &[String]) -> Option<String> {
    let mut lts = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-j" => {
                args.next();
            }
            "--lts" => lts = Some("lts/*".to_owned()),
            flag if flag.starts_with('-') => {
                if let Some(name) = flag.strip_prefix("--lts=") {
                    lts = Some(format!("lts/{}", name.to_lowercase()));
                }
            }
            version => return Some(version.to_owned()),
        }
    }
    lts
}

struct NvmCommand;

fn say(stream: &mut dyn Write, text: &str) -> Result<(), PluginError> {
    writeln!(stream, "{text}").map_err(PluginError::from)
}

impl NvmCommand {
    fn use_version(
        &self,
        spec: Option<&str>,
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
        nvm: &NvmDir,
    ) -> Result<i32, PluginError> {
        let spec = match spec {
            Some(spec) => spec.to_owned(),
            None => match find_nvmrc(shell.cwd()) {
                Some(spec) => spec,
                None => {
                    say(io.stderr, "nvm: no version given and no .nvmrc found")?;
                    return Ok(1);
                }
            },
        };
        let Some(target) = nvm.resolve(&spec) else {
            say(
                io.stderr,
                &format!("N/A: version \"{spec}\" is not yet installed."),
            )?;
            say(
                io.stderr,
                &format!("\nYou need to run `nvm install {spec}` to install and use it."),
            )?;
            return Ok(3);
        };
        activate(shell, nvm, &target);
        let message = match &target {
            Target::System => "Now using system version of node.".to_owned(),
            Target::Node(version) => match nvm.npm_version(version) {
                Some(npm) => format!("Now using node {} (npm v{npm})", version.name()),
                None => format!("Now using node {}", version.name()),
            },
        };
        say(io.stdout, &message)?;
        Ok(0)
    }

    fn list(&self, io: &mut Io<'_>, shell: &dyn Shell, nvm: &NvmDir) -> Result<i32, PluginError> {
        let active = current(shell, nvm);
        for version in nvm.installed().iter().rev() {
            let mark = if Some(version) == active.as_ref() {
                "->"
            } else {
                "  "
            };
            say(io.stdout, &format!("{mark} {:>12}", version.name()))?;
        }
        if let Some(default) = nvm.alias("default") {
            let resolved = match nvm.resolve("default") {
                Some(Target::Node(v)) => v.name(),
                Some(Target::System) => "system".to_owned(),
                None => "N/A".to_owned(),
            };
            say(io.stdout, &format!("default -> {default} (-> {resolved})"))?;
        }
        Ok(0)
    }

    /// Runs the real nvm in bash, streaming its output into `io`.
    fn delegate(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &dyn Shell,
        nvm: &NvmDir,
    ) -> Result<i32, PluginError> {
        let script = nvm.0.join("nvm.sh");
        if !script.exists() {
            say(io.stderr, &format!("nvm: {} not found", script.display()))?;
            return Ok(127);
        }
        let Some(mut bash) = process(shell, "bash") else {
            say(io.stderr, "nvm: bash is required for this command")?;
            return Ok(127);
        };
        let mut child = bash
            .arg("-c")
            .arg(r#"export NVM_DIR="$1"; shift; . "$NVM_DIR/nvm.sh" --no-use && nvm "$@""#)
            .arg("nvm")
            .arg(&nvm.0)
            .args(&args[1..])
            .stdout(Stdio::piped())
            .spawn()
            .map_err(PluginError::from)?;
        if let Some(mut out) = child.stdout.take() {
            let mut chunk = [0u8; 8192];
            while let Ok(read) = out.read(&mut chunk) {
                if read == 0 {
                    break;
                }
                io.stdout
                    .write_all(&chunk[..read])
                    .map_err(PluginError::from)?;
                let _ = io.stdout.flush();
            }
        }
        let status = child.wait().map_err(PluginError::from)?;
        Ok(status.code().unwrap_or(1))
    }
}

impl Command for NvmCommand {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let Some(nvm) = NvmDir::from_shell(shell) else {
            return Err(PluginError::new(
                NVM_VERSION_NOT_FOUND,
                "HOME and NVM_DIR are unset",
            ));
        };
        let spec = args.get(2).map(String::as_str);
        match args.get(1).map(String::as_str) {
            Some("use") => self.use_version(spec, io, shell, &nvm),
            Some("current") => {
                let text = current(shell, &nvm).map_or_else(|| "system".to_owned(), |v| v.name());
                say(io.stdout, &text)?;
                Ok(0)
            }
            Some("ls" | "list") if spec.is_none() => self.list(io, shell, &nvm),
            Some("which") => {
                let target = spec.map_or_else(
                    || current(shell, &nvm).map(Target::Node),
                    |s| nvm.resolve(s),
                );
                let Some(Target::Node(version)) = target else {
                    say(io.stderr, "N/A: version is not installed")?;
                    return Ok(1);
                };
                say(io.stdout, &nvm.bin(&version).join("node").to_string_lossy())?;
                Ok(0)
            }
            Some("install") => {
                let status = self.delegate(args, io, shell, &nvm)?;
                // bash switched versions in its own process; do it here too.
                let rest = &args[2..];
                if status != 0 || rest.iter().any(|a| a == "--help" || a == "-h") {
                    return Ok(status);
                }
                let spec = installed_spec(rest)
                    .or_else(|| find_nvmrc(shell.cwd()))
                    .unwrap_or_else(|| "node".to_owned());
                self.use_version(Some(&spec), io, shell, &nvm)
            }
            _ => self.delegate(args, io, shell, &nvm),
        }
    }
}

/// Puts the default node on `PATH` before the first prompt, and follows
/// `.nvmrc` on `cd` when enabled.
struct Activate {
    done: Arc<AtomicBool>,
    follow_nvmrc: bool,
}

impl Hook for Activate {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let Some(nvm) = NvmDir::from_shell(shell) else {
            return Ok(());
        };
        match event {
            // `Ready` covers `hzksh -ic` (editors reading the environment);
            // `Precmd` covers `--norc`, where `Ready` does not fire.
            HookEvent::Ready | HookEvent::Precmd if !self.done.swap(true, Ordering::Relaxed) => {
                if current(shell, &nvm).is_some() {
                    return Ok(());
                }
                if let Some(target) = nvm.resolve("default") {
                    activate(shell, &nvm, &target);
                }
            }
            HookEvent::Chpwd { new, .. } if self.follow_nvmrc => {
                let Some(spec) = find_nvmrc(new) else {
                    return Ok(());
                };
                match nvm.resolve(&spec) {
                    None => {
                        eprintln!("nvm: .nvmrc wants {spec}, not installed (nvm install {spec})");
                    }
                    Some(Target::System) if current(shell, &nvm).is_some() => {
                        activate(shell, &nvm, &Target::System);
                        eprintln!("Now using system version of node.");
                    }
                    Some(Target::Node(version))
                        if current(shell, &nvm).as_ref() != Some(&version) =>
                    {
                        activate(shell, &nvm, &Target::Node(version.clone()));
                        eprintln!("Now using node {}", version.name());
                    }
                    Some(_) => {}
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_nvm() -> (NvmDir, hzksh_testdir::TempDir) {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-nvm-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        for v in ["v18.20.4", "v22.1.0", "v22.12.0", "v26.13.0"] {
            std::fs::create_dir_all(dir.join("versions/node").join(v).join("bin")).unwrap();
        }
        std::fs::create_dir_all(dir.join("alias/lts")).unwrap();
        std::fs::write(dir.join("alias/default"), "lts/*\n").unwrap();
        std::fs::write(dir.join("alias/lts/*"), "lts/jod\n").unwrap();
        std::fs::write(dir.join("alias/lts/jod"), "v22.12.0\n").unwrap();
        std::fs::write(dir.join("alias/loop"), "loop\n").unwrap();
        (NvmDir(dir.to_path_buf()), dir)
    }

    fn node(v: &str) -> Option<Target> {
        Some(Target::Node(Version::parse(v).unwrap()))
    }

    #[test]
    fn resolves_versions_aliases_and_chains() {
        let (nvm, _dir) = fake_nvm();
        assert_eq!(nvm.resolve("22"), node("22.12.0"), "newest of the major");
        assert_eq!(nvm.resolve("v22.1"), node("22.1.0"));
        assert_eq!(nvm.resolve("22.1.0"), node("22.1.0"));
        assert_eq!(
            nvm.resolve("default"),
            node("22.12.0"),
            "default → lts/* → lts/jod"
        );
        assert_eq!(nvm.resolve("node"), node("26.13.0"));
        assert_eq!(nvm.resolve("system"), Some(Target::System));
        assert_eq!(nvm.resolve("20"), None);
        assert_eq!(nvm.resolve("loop"), None, "alias cycle ends");
        assert_eq!(nvm.resolve("../../etc/passwd"), None);
        std::fs::remove_dir_all(&nvm.0).unwrap();
    }

    struct FakeShell {
        cwd: PathBuf,
        vars: std::collections::HashMap<String, String>,
    }

    impl Shell for FakeShell {
        fn cwd(&self) -> &Path {
            &self.cwd
        }
        fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
            self.cwd = path.to_path_buf();
            Ok(())
        }
        fn var(&self, name: &str) -> Option<String> {
            self.vars.get(name).cloned()
        }
        fn set_var(&mut self, name: &str, value: &str, _: bool) {
            self.vars.insert(name.to_owned(), value.to_owned());
        }
        fn unset_var(&mut self, name: &str) {
            self.vars.remove(name);
        }
        fn last_status(&self) -> i32 {
            0
        }
        fn history(&self, _: usize) -> Vec<String> {
            Vec::new()
        }
        fn env(&self) -> Vec<(String, String)> {
            self.vars.clone().into_iter().collect()
        }
    }

    /// A temp nvm with a `nvm.sh` whose `install` makes `installs`, and a
    /// shell in a project inside it.
    fn install_setup(name: &str, installs: &str) -> (hzksh_testdir::TempDir, FakeShell) {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-nvm-{name}-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        for v in ["v18.20.4", "v26.13.0"] {
            std::fs::create_dir_all(dir.join("versions/node").join(v).join("bin")).unwrap();
        }
        std::fs::create_dir_all(dir.join("alias/lts")).unwrap();
        std::fs::create_dir_all(dir.join("project")).unwrap();
        std::fs::write(dir.join("alias/lts/*"), "v22.12.0\n").unwrap();
        std::fs::write(dir.join("project/.nvmrc"), "18\n").unwrap();
        std::fs::write(
            dir.join("nvm.sh"),
            format!("nvm() {{ mkdir -p \"$NVM_DIR/versions/node/{installs}/bin\"; }}\n"),
        )
        .unwrap();
        let vars = [
            ("NVM_DIR", dir.to_string_lossy().into_owned()),
            ("PATH", "/usr/bin:/bin".to_owned()),
        ];
        let shell = FakeShell {
            cwd: dir.join("project"),
            vars: vars.map(|(k, v)| (k.to_owned(), v)).into(),
        };
        (dir, shell)
    }

    fn run_nvm(shell: &mut FakeShell, args: &[&str]) -> (i32, String) {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        let (mut stdin, mut stdout, mut stderr) = (std::io::empty(), Vec::new(), Vec::new());
        let mut io = Io {
            stdin: &mut stdin,
            stdout: &mut stdout,
            stderr: &mut stderr,
            color: false,
        };
        let status = NvmCommand.run(&args, &mut io, shell).unwrap();
        (status, String::from_utf8_lossy(&stdout).into_owned())
    }

    #[test]
    fn install_activates_what_it_installed() {
        for (name, args, installs) in [
            ("lts", &["nvm", "install", "--lts"][..], "v22.12.0"),
            ("nvmrc", &["nvm", "install"][..], "v18.20.4"),
        ] {
            let (dir, mut shell) = install_setup(name, installs);
            let (status, out) = run_nvm(&mut shell, args);
            assert_eq!(
                (status, out),
                (0, format!("Now using node {installs}\n")),
                "{name}"
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn nvmrc_comments_and_system() {
        let (dir, mut shell) = install_setup("system", "v22.12.0");
        std::fs::write(dir.join("project/.nvmrc"), "# pinned\nv18.20.4 # x\n").unwrap();
        assert_eq!(find_nvmrc(&shell.cwd).as_deref(), Some("v18.20.4"));
        std::fs::write(dir.join("project/.nvmrc"), "system\n").unwrap();
        let bin = dir.join("versions/node/v18.20.4/bin");
        shell.set_var("PATH", &format!("{}:/usr/bin", bin.display()), true);
        let hook = Activate {
            done: Arc::new(AtomicBool::new(true)),
            follow_nvmrc: true,
        };
        let cwd = shell.cwd.clone();
        let event = HookEvent::Chpwd {
            old: &dir,
            new: &cwd,
        };
        hook.call(&event, &mut shell).unwrap();
        assert_eq!(shell.var("PATH").as_deref(), Some("/usr/bin"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn switching_replaces_only_nvm_entries() {
        let versions = Path::new("/h/.nvm/versions/node");
        let path = "/h/.nvm/versions/node/v18.0.0/bin:/usr/bin:/bin";
        let bin = versions.join("v22.0.0/bin");
        assert_eq!(
            switch_path(path, versions, Some(&bin)),
            "/h/.nvm/versions/node/v22.0.0/bin:/usr/bin:/bin"
        );
        assert_eq!(switch_path(path, versions, None), "/usr/bin:/bin");
    }
}
