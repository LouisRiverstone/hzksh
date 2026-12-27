//! Updates from GitHub releases.
//!
//! An interactive shell checks the latest release at most once a day, in a
//! background thread, and stores the answer. The next interactive shell
//! that finds a newer version asks, before its first prompt, whether to
//! install it. `hzksh update` checks and installs right away. Installing
//! runs the release's `install.sh`: the distro package when hzksh lives in
//! `/usr`, else the binary next to the running one.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::ShellError;
use crate::ui::Steps;

pub const UPDATE_CHECK_FAILED: &str = "UPDATE_CHECK_FAILED";
pub const UPDATE_INSTALL_FAILED: &str = "UPDATE_INSTALL_FAILED";
pub const UPDATE_ROLLBACK_FAILED: &str = "UPDATE_ROLLBACK_FAILED";
pub const UPDATE_UNSIGNED: &str = "UPDATE_UNSIGNED";

/// The public key releases are signed with (minisign, Ed25519); the same
/// as `packaging/minisign.pub` and `install.sh`.
pub const RELEASE_KEY: &str = "untrusted comment: minisign public key: 98A2E8A03B62E5B7\nRWS35WI7oOiimINl5bCvX/SJV0sr8gYm22sC1hnTcQtV/9t45+pT+ZWg";

const REPO: &str = "LouisRiverstone/hzksh";
const CHECK_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// What the last check found, kept in `$XDG_STATE_HOME/hzksh/update`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct State {
    /// Unix time of the last check, successful or not.
    pub checked_at: u64,
    pub latest: Option<String>,
    /// A version the user said no to: not offered again.
    pub declined: Option<String>,
}

impl State {
    pub fn parse(text: &str) -> State {
        let mut state = State::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "checked_at" => state.checked_at = value.parse().unwrap_or(0),
                "latest" if !value.is_empty() => state.latest = Some(value.to_owned()),
                "declined" if !value.is_empty() => state.declined = Some(value.to_owned()),
                _ => {}
            }
        }
        state
    }

    pub fn render(&self) -> String {
        format!(
            "checked_at={}\nlatest={}\ndeclined={}\n",
            self.checked_at,
            self.latest.as_deref().unwrap_or(""),
            self.declined.as_deref().unwrap_or("")
        )
    }

    pub fn read(path: &Path) -> State {
        std::fs::read_to_string(path)
            .map(|text| State::parse(&text))
            .unwrap_or_default()
    }

    /// Written next to the target, then renamed: two shells finishing a
    /// check at once never leave a half-written file.
    pub fn write(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let staged = path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&staged, self.render())?;
        std::fs::rename(&staged, path)
    }

    pub fn is_due(&self, now: u64) -> bool {
        self.checked_at == 0 || now.saturating_sub(self.checked_at) >= CHECK_EVERY.as_secs()
    }

    /// The version to offer instead of `current`, if any.
    pub fn offer(&self, current: &str) -> Option<&str> {
        let latest = self.latest.as_deref()?;
        if !is_newer(latest, current) || self.declined.as_deref() == Some(latest) {
            return None;
        }
        Some(latest)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn state_file(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let base = vars("XDG_STATE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| vars("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("hzksh/update"))
}

/// Where the binary an update replaced is kept, with its version.
pub fn previous_dir(vars: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    state_file(vars).map(|file| file.with_file_name("previous"))
}

/// Copies `from` to `to` through a file next to `to` and a rename: a shell
/// starting at that moment finds the old file or the new one, never half.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let staged = to.with_file_name(format!(
        ".{}.new",
        to.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("hzksh")
    ));
    std::fs::copy(from, &staged)?;
    let mut permissions = std::fs::metadata(&staged)?.permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
    std::fs::set_permissions(&staged, permissions)?;
    std::fs::rename(&staged, to).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// Keeps `binary` (version `version`) in `dir` for `hzksh update --rollback`.
pub fn keep_previous(binary: &Path, version: &str, dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    replace_file(binary, &dir.join("hzksh"))?;
    std::fs::write(dir.join("version"), format!("{version}\n"))
}

/// The version of the kept binary, if it still runs.
pub fn kept_version(dir: &Path) -> Option<String> {
    let out = Command::new(dir.join("hzksh"))
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let version = text.trim().strip_prefix("hzksh ")?;
    (out.status.success() && parse_version(version).is_some()).then(|| version.to_owned())
}

/// Puts the kept binary in place of `binary` (version `current`), and
/// keeps `binary` in its place: a second rollback goes forward again.
/// Returns the version now installed.
pub fn swap_with_previous(binary: &Path, current: &str, dir: &Path) -> Result<String, ShellError> {
    let failed = |message: String| ShellError::new(UPDATE_ROLLBACK_FAILED, message);
    let Some(version) = kept_version(dir) else {
        return Err(failed(format!(
            "no earlier version to go back to in {}; `hzksh update` keeps one from the next update on",
            dir.display()
        )));
    };
    let parked = dir.join("hzksh.rollback");
    std::fs::copy(dir.join("hzksh"), &parked)
        .map_err(|e| failed(format!("{}: {e}", parked.display())))?;
    let result = keep_previous(binary, current, dir)
        .and_then(|()| replace_file(&parked, binary))
        .map_err(|e| failed(format!("{}: {e}", binary.display())));
    let _ = std::fs::remove_file(&parked);
    result.map(|()| version)
}

/// `hzksh update --rollback`.
fn rollback() -> Result<(), ShellError> {
    let failed = |message: String| ShellError::new(UPDATE_ROLLBACK_FAILED, message);
    let binary = crate::builtins::current_binary().map_err(|e| failed(e.to_string()))?;
    if install_mode(&binary).1.is_none() {
        return Err(failed(format!(
            "{} came from a distro package; install the earlier version with the package manager",
            binary.display()
        )));
    }
    let vars = |name: &str| std::env::var(name).ok();
    let dir = previous_dir(&vars).ok_or_else(|| failed("HOME is not set".to_owned()))?;
    let version = swap_with_previous(&binary, CURRENT, &dir)?;
    // The version left behind is not offered again at the next start.
    if let Some(path) = state_file(&vars) {
        let mut state = State::read(&path);
        state.declined = Some(CURRENT.to_owned());
        let _ = state.write(&path);
    }
    println!(
        "hzksh {version} is back in place of {CURRENT}; run `reload` in open shells to switch\n\
         `hzksh update --rollback` again returns to {CURRENT}"
    );
    Ok(())
}

/// `1.2.3` (an optional leading `v`, pre-release suffix ignored).
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches('v');
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(candidate), Some(current)) => candidate > current,
        _ => false,
    }
}

/// `"tag_name": "v1.2.3"` in the releases API answer.
pub fn tag_from_json(json: &str) -> Option<String> {
    let rest = &json[json.find("\"tag_name\"")? + "\"tag_name\"".len()..];
    let rest = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    Some(rest[..rest.find('"')?].to_owned())
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Downloads `url` into `target` ("-" is stdout) with `curl`, or with the
/// `wget` of systems without curl (Alpine's busybox).
fn fetch(url: &str, target: &str, seconds: &str) -> Option<String> {
    output("curl", &["-fsSL", "--max-time", seconds, "-o", target, url])
        .or_else(|| output("wget", &["-q", "-T", seconds, "-O", target, url]))
}

/// Latest release version. `gh` first (it also reaches a private
/// repository), then the public API with `curl` or `wget`.
pub fn latest_release() -> Result<String, ShellError> {
    let api = format!("repos/{REPO}/releases/latest");
    let json = output("gh", &["api", &api])
        .or_else(|| fetch(&format!("https://api.github.com/{api}"), "-", "10"))
        .ok_or_else(|| {
            ShellError::new(
                UPDATE_CHECK_FAILED,
                "no release found, or GitHub unreachable (needs gh, curl or wget)",
            )
        })?;
    let tag = tag_from_json(&json)
        .ok_or_else(|| ShellError::new(UPDATE_CHECK_FAILED, "no release found"))?;
    Ok(tag.trim_start_matches('v').to_owned())
}

/// Starts the daily check in the background when it is due. It never
/// blocks: the answer is for the next shell.
pub fn check_in_background(state_path: PathBuf) {
    let state = State::read(&state_path);
    let now = now();
    if !state.is_due(now) {
        return;
    }
    std::thread::spawn(move || {
        let latest = latest_release().ok().or(state.latest.clone());
        let checked = State {
            checked_at: now,
            latest,
            ..state
        };
        let _ = checked.write(&state_path);
    });
}

/// Whether `binary` belongs to a distro package: `/usr/local` does not.
pub(crate) fn packaged(binary: &Path) -> bool {
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .any(|dir| binary.starts_with(dir))
}

/// `install.sh` arguments for the binary at `binary`: one from a distro
/// package is left to it, anything else is replaced in place.
pub fn install_mode(binary: &Path) -> (Vec<&'static str>, Option<PathBuf>) {
    if packaged(binary) {
        return (Vec::new(), None);
    }
    (vec!["--binary"], binary.parent().map(Path::to_path_buf))
}

/// Steps shown on stderr, as the user's config.toml allows.
fn steps() -> Steps {
    let config = crate::config::config_dir(&|name| std::env::var(name).ok())
        .map(|dir| crate::config::Config::load(&dir.join("config.toml")).0)
        .unwrap_or_default();
    Steps::for_stderr(&config)
}

/// The last lines of a failed program's output, for the error message.
fn tail(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(5)..].join("\n")
}

/// The hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Checks that `signature` is `key`'s minisign signature of `sums`, and
/// that `sums` lists `file` with the hash of `contents`.
pub fn check_signed(
    sums: &[u8],
    signature: &str,
    key: &str,
    file: &str,
    contents: &[u8],
) -> Result<(), String> {
    let key = minisign_verify::PublicKey::decode(key.trim())
        .map_err(|error| format!("the release key does not read: {error}"))?;
    let signature = minisign_verify::Signature::decode(signature.trim())
        .map_err(|error| format!("SHA256SUMS.minisig does not read: {error}"))?;
    key.verify(sums, &signature, false)
        .map_err(|_| "SHA256SUMS is not signed by the hzksh release key".to_owned())?;
    let listed = String::from_utf8_lossy(sums)
        .lines()
        .find_map(|line| {
            let (hash, name) = line.split_once(char::is_whitespace)?;
            (name.trim_start().trim_start_matches('*') == file).then(|| hash.to_owned())
        })
        .ok_or_else(|| format!("{file} is not listed in SHA256SUMS"))?;
    match listed == sha256_hex(contents) {
        true => Ok(()),
        false => Err(format!("{file} does not match its hash in SHA256SUMS")),
    }
}

/// Downloads asset `name` of release `tag` into `dir`, with `gh` when it
/// is logged in, else over HTTPS.
pub fn download(tag: &str, name: &str, dir: &Path) -> bool {
    let dir_text = dir.display().to_string();
    let args = [
        "release",
        "download",
        tag,
        "-R",
        REPO,
        "-p",
        name,
        "-D",
        &dir_text,
        "--clobber",
    ];
    if output("gh", &args).is_some() && dir.join(name).is_file() {
        return true;
    }
    let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
    fetch(&url, &dir.join(name).display().to_string(), "30").is_some()
}

/// Runs the `install.sh` of release `version` for the running binary.
pub fn install(version: &str) -> Result<(), ShellError> {
    let steps = steps();
    let failed = |message: String| ShellError::new(UPDATE_INSTALL_FAILED, message);
    let binary = crate::builtins::current_binary().map_err(|e| failed(e.to_string()))?;
    let tag = format!("v{version}");
    // Private and new: what is downloaded here is run.
    let dir = crate::fsx::private_temp_dir("hzksh-update")
        .map_err(|e| failed(format!("{}: {e}", std::env::temp_dir().display())))?;
    let script = dir.join("install.sh");
    let assets = ["install.sh", "SHA256SUMS", "SHA256SUMS.minisig"];
    let downloaded = steps.run(&format!("downloading hzksh {version}"), |_| {
        let missing: Vec<&str> = assets
            .into_iter()
            .filter(|name| !download(&tag, name, &dir))
            .collect();
        match missing.as_slice() {
            [] => Ok(()),
            ["SHA256SUMS.minisig"] => Err(ShellError::new(
                UPDATE_UNSIGNED,
                format!(
                    "hzksh {version} has no signature, so it was not installed; \
                     releases before the first signed one install by hand with install.sh"
                ),
            )),
            _ => Err(failed(format!(
                "could not download {} of {tag}",
                missing.join(", ")
            ))),
        }
    });
    let checked = downloaded.and_then(|()| {
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap_or_default();
        let signature = String::from_utf8_lossy(&read("SHA256SUMS.minisig")).into_owned();
        steps.run("checking the signature", |_| {
            check_signed(
                &read("SHA256SUMS"),
                &signature,
                RELEASE_KEY,
                "install.sh",
                &read("install.sh"),
            )
            .map_err(|message| {
                ShellError::new(UPDATE_UNSIGNED, format!("{message}; not installed"))
            })
        })
    });
    if let Err(error) = checked {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(error);
    }
    let (args, install_dir) = install_mode(&binary);
    // The binary about to be replaced stays for `hzksh update --rollback`.
    if install_dir.is_some()
        && let Some(previous) = previous_dir(&|name| std::env::var(name).ok())
        && let Err(error) = keep_previous(&binary, CURRENT, &previous)
    {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(failed(format!(
            "could not keep the current binary for a rollback in {}: {error}",
            previous.display()
        )));
    }
    let mut command = Command::new("sh");
    command
        .arg(&script)
        .args(&args)
        .env("HZKSH_VERSION", version)
        // Already checked against the signature: install.sh uses this one.
        .env("HZKSH_SHA256SUMS", dir.join("SHA256SUMS"))
        // An update never asks to change the login shell.
        .env("HZKSH_NO_PROMPT", "1");
    if let Some(install_dir) = install_dir {
        command.env("HZKSH_INSTALL_DIR", install_dir);
    }
    // install.sh checks the checksum before replacing anything.
    let result = steps.run("verifying and installing", |_| match command.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(failed(format!("install.sh failed:\n{}", tail(&out.stderr)))),
        Err(error) => Err(failed(format!("sh: {error}"))),
    });
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// `[update] check = false` in config.toml turns the check off.
pub fn enabled(config: &crate::config::Config) -> bool {
    config
        .section("update")
        .and_then(|table| table.get("check"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// Yes unless the answer starts with `n`; an empty answer is yes.
pub fn accepts(answer: &str) -> bool {
    !answer.trim().to_lowercase().starts_with('n')
}

/// Before the first prompt: offers the version a previous check found.
/// `Ok(true)` when a new version was installed and the shell should restart.
pub fn offer(state_path: &Path) -> Result<bool, ShellError> {
    let mut state = State::read(state_path);
    let Some(latest) = state.offer(CURRENT).map(str::to_owned) else {
        return Ok(false);
    };
    let question =
        format!("hzksh {latest} is available (you have {CURRENT}). Install it now? [Y/n] ");
    eprint!("{}", crate::i18n::tr(&question));
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    if std::io::stdin().lock().read_line(&mut answer).unwrap_or(0) == 0 {
        return Ok(false);
    }
    if !accepts(&answer) {
        state.declined = Some(latest);
        let _ = state.write(state_path);
        eprintln!("hzksh: skipped; run `hzksh update` to install it later");
        return Ok(false);
    }
    install(&latest)?;
    Ok(true)
}

/// `hzksh update [--check]`.
pub fn run(args: &[String]) -> Result<(), ShellError> {
    let check_only = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        [flag] if flag == "--rollback" => return rollback(),
        _ => {
            return Err(ShellError::new(
                UPDATE_CHECK_FAILED,
                "usage: hzksh update [--check | --rollback]",
            ));
        }
    };
    let latest = steps().run("checking the latest release", |_| latest_release())?;
    if let Some(path) = state_file(&|name| std::env::var(name).ok()) {
        let mut state = State::read(&path);
        state.checked_at = now();
        state.latest = Some(latest.clone());
        let _ = state.write(&path);
    }
    if !is_newer(&latest, CURRENT) {
        println!("hzksh {CURRENT} is up to date");
        return Ok(());
    }
    if check_only {
        println!("hzksh {latest} is available (you have {CURRENT}); run `hzksh update`");
        return Ok(());
    }
    install(&latest)?;
    println!("hzksh {latest} installed; run `reload` in open shells to switch");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A script that answers `--version` like hzksh does.
    fn fake_hzksh(path: &Path, version: &str) {
        std::fs::write(path, format!("#!/bin/sh\necho hzksh {version}\n")).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(path, permissions).unwrap();
    }

    /// A key pair made for this test only, and its signature of
    /// `SIGNED_SUMS` (made with `rsign sign -E`).
    const TEST_KEY: &str = include_str!("../tests/fixtures/release/test.pub");
    const TEST_SIGNATURE: &str = include_str!("../tests/fixtures/release/SHA256SUMS.minisig");
    const SIGNED_SUMS: &[u8] = include_bytes!("../tests/fixtures/release/SHA256SUMS");

    #[test]
    fn the_release_key_is_the_same_everywhere() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
        assert_eq!(read("packaging/minisign.pub").trim(), RELEASE_KEY);
        let key = RELEASE_KEY.lines().nth(1).unwrap();
        assert!(
            read("install.sh").contains(&format!("RELEASE_KEY=\"{key}\"")),
            "install.sh has another key"
        );
    }

    #[test]
    fn only_a_release_signed_by_the_key_installs() {
        let script: &[u8] = b"#!/bin/sh\necho install\n";
        assert_eq!(
            check_signed(SIGNED_SUMS, TEST_SIGNATURE, TEST_KEY, "install.sh", script),
            Ok(())
        );
        let changed = check_signed(
            SIGNED_SUMS,
            TEST_SIGNATURE,
            TEST_KEY,
            "install.sh",
            b"#!/bin/sh\nrm -rf ~\n",
        );
        assert_eq!(
            changed,
            Err("install.sh does not match its hash in SHA256SUMS".to_owned())
        );
        let mut forged = SIGNED_SUMS.to_vec();
        forged[0] ^= 1;
        let unsigned = check_signed(&forged, TEST_SIGNATURE, TEST_KEY, "install.sh", script);
        assert_eq!(
            unsigned,
            Err("SHA256SUMS is not signed by the hzksh release key".to_owned())
        );
        // The real release key did not sign the test file.
        assert!(
            check_signed(
                SIGNED_SUMS,
                TEST_SIGNATURE,
                RELEASE_KEY,
                "install.sh",
                script
            )
            .is_err()
        );
        let missing = check_signed(
            SIGNED_SUMS,
            TEST_SIGNATURE,
            TEST_KEY,
            "hzksh.tar.gz",
            script,
        );
        assert_eq!(
            missing,
            Err("hzksh.tar.gz is not listed in SHA256SUMS".to_owned())
        );
    }

    #[test]
    fn rollback_swaps_the_binary_with_the_kept_one_and_back() {
        let root = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-rollback-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&root);
        let (bin, kept) = (root.join("bin"), root.join("state/previous"));
        std::fs::create_dir_all(&bin).unwrap();
        let binary = bin.join("hzksh");
        let nothing = swap_with_previous(&binary, "0.2.0", &kept).unwrap_err();
        assert_eq!(nothing.code, UPDATE_ROLLBACK_FAILED);
        // An update from 0.1.0 kept it, then put 0.2.0 in place.
        fake_hzksh(&binary, "0.1.0");
        keep_previous(&binary, "0.1.0", &kept).unwrap();
        fake_hzksh(&binary, "0.2.0");
        assert_eq!(kept_version(&kept).as_deref(), Some("0.1.0"));
        assert_eq!(
            swap_with_previous(&binary, "0.2.0", &kept).unwrap(),
            "0.1.0"
        );
        // A fork in another test can still hold the script open for writing
        // for a moment ("Text file busy"): try again.
        let runs = |path: &Path| {
            let mut tries = 0;
            loop {
                match Command::new(path).arg("--version").output() {
                    Ok(output) => return String::from_utf8(output.stdout).unwrap(),
                    Err(error)
                        if error.kind() == std::io::ErrorKind::ExecutableFileBusy && tries < 50 =>
                    {
                        tries += 1;
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                    Err(error) => panic!("{error}"),
                }
            }
        };
        assert_eq!(runs(&binary), "hzksh 0.1.0\n");
        assert_eq!(kept_version(&kept).as_deref(), Some("0.2.0"));
        assert_eq!(
            swap_with_previous(&binary, "0.1.0", &kept).unwrap(),
            "0.2.0"
        );
        assert_eq!(runs(&binary), "hzksh 0.2.0\n");
        let leftovers: Vec<_> = std::fs::read_dir(&kept)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(leftovers.len(), 2, "{leftovers:?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn versions_compare_numerically() {
        assert_eq!(parse_version("v1.10.2"), Some((1, 10, 2)));
        assert_eq!(parse_version("0.2.0-rc.1"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }

    #[test]
    fn state_round_trips_and_tolerates_junk() {
        let state = State {
            checked_at: 42,
            latest: Some("0.2.0".into()),
            declined: None,
        };
        assert_eq!(State::parse(&state.render()), state);
        assert_eq!(State::parse("nonsense\nchecked_at=x\n"), State::default());
    }

    #[test]
    fn checks_once_a_day() {
        let state = State {
            checked_at: 1_000_000,
            ..State::default()
        };
        assert!(!state.is_due(1_000_000 + 3600));
        assert!(state.is_due(1_000_000 + 24 * 3600));
        assert!(State::default().is_due(5));
    }

    #[test]
    fn offers_only_newer_and_not_declined() {
        let mut state = State {
            latest: Some("0.3.0".into()),
            ..State::default()
        };
        assert_eq!(state.offer("0.2.0"), Some("0.3.0"));
        assert_eq!(state.offer("0.3.0"), None);
        state.declined = Some("0.3.0".into());
        assert_eq!(state.offer("0.2.0"), None);
        state.latest = Some("0.4.0".into());
        assert_eq!(state.offer("0.2.0"), Some("0.4.0"));
    }

    #[test]
    fn reads_the_tag_from_the_api_answer() {
        let json = r#"{"url": "x", "tag_name" : "v0.2.1", "name": "hzksh 0.2.1"}"#;
        assert_eq!(tag_from_json(json).as_deref(), Some("v0.2.1"));
        assert_eq!(tag_from_json(r#"{"message": "Not Found"}"#), None);
    }

    #[test]
    fn package_installs_use_the_distro_package() {
        assert_eq!(install_mode(Path::new("/usr/bin/hzksh")), (vec![], None));
        assert_eq!(
            install_mode(Path::new("/usr/local/bin/hzksh")).1,
            Some(PathBuf::from("/usr/local/bin"))
        );
        assert_eq!(
            install_mode(Path::new("/home/u/.local/bin/hzksh")),
            (vec!["--binary"], Some(PathBuf::from("/home/u/.local/bin")))
        );
    }

    #[test]
    fn empty_answer_means_yes() {
        assert!(accepts("\n"));
        assert!(accepts("y\n"));
        assert!(accepts("Yes"));
        assert!(!accepts("n\n"));
        assert!(!accepts("No"));
    }

    #[test]
    fn state_file_follows_xdg() {
        let vars = |name: &str| match name {
            "HOME" => Some("/home/u".to_owned()),
            _ => None,
        };
        assert_eq!(
            state_file(&vars),
            Some(PathBuf::from("/home/u/.local/state/hzksh/update"))
        );
        let xdg = |name: &str| (name == "XDG_STATE_HOME").then(|| "/s".to_owned());
        assert_eq!(state_file(&xdg), Some(PathBuf::from("/s/hzksh/update")));
    }

    #[test]
    fn state_writes_atomically() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-update-test-{}", std::process::id())),
        );
        let path = dir.join("nested/update");
        let state = State {
            checked_at: 7,
            latest: Some("1.0.0".into()),
            declined: Some("1.0.0".into()),
        };
        state.write(&path).unwrap();
        assert_eq!(State::read(&path), state);
        assert_eq!(
            std::fs::read_dir(path.parent().unwrap()).unwrap().count(),
            1
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
