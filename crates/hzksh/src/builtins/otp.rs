//! `otp`: codes of two-factor authentication (TOTP, RFC 6238). `otp add
//! NAME` asks for the secret (base32, or the `otpauth://` URL of a QR
//! code) without showing it, keeps it in `pass` or the system keyring and
//! names it under `[secrets]` as `OTP_NAME`, the same place `with` reads
//! keys from. `otp NAME` prints the code and the seconds it has left; `-c`
//! copies it. `otp` alone opens a picker of the names.
//!
//! The secret is read when needed and kept in memory only, like every
//! `[secrets]` value: never in a variable, the history or on the screen.

use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use super::io_error;
use crate::ShellError;
use crate::digest::{Algorithm, Hasher};
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: otp [NAME] [-c] | otp add NAME";
const OTP_USAGE: &str = "OTP_USAGE";
const OTP_INVALID: &str = "OTP_INVALID";
const OTP_STORE: &str = "OTP_STORE";
/// The `[secrets]` names `otp` owns start with this.
const PREFIX: &str = "OTP_";

/// What a code is made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Totp {
    pub key: Vec<u8>,
    pub algorithm: Algorithm,
    pub digits: u32,
    pub period: u64,
}

/// HMAC (RFC 2104) with SHA-1, SHA-256 or SHA-512.
pub fn hmac(algorithm: Algorithm, key: &[u8], message: &[u8]) -> Vec<u8> {
    let block = match algorithm {
        Algorithm::Sha512 => 128,
        _ => 64,
    };
    let hash = |parts: &[&[u8]]| {
        let mut hasher = Hasher::new(algorithm);
        for part in parts {
            hasher.update(part);
        }
        hasher.bytes()
    };
    let mut padded = match key.len() > block {
        true => hash(&[key]),
        false => key.to_vec(),
    };
    padded.resize(block, 0);
    let inner: Vec<u8> = padded.iter().map(|byte| byte ^ 0x36).collect();
    let outer: Vec<u8> = padded.iter().map(|byte| byte ^ 0x5c).collect();
    let inside = hash(&[&inner, message]);
    hash(&[&outer, &inside])
}

impl Totp {
    /// The code at `now` (seconds since the epoch), zero-padded.
    pub fn code(&self, now: u64) -> String {
        let counter = now / self.period.max(1);
        let mac = hmac(self.algorithm, &self.key, &counter.to_be_bytes());
        let Some(&last) = mac.last() else {
            return String::new();
        };
        let at = usize::from(last & 0x0f);
        let Some(part) = mac.get(at..at + 4) else {
            return String::new();
        };
        let number = u32::from_be_bytes([part[0] & 0x7f, part[1], part[2], part[3]]);
        let digits = self.digits.clamp(6, 10);
        let modulo = 10u64.pow(digits);
        format!(
            "{:0width$}",
            u64::from(number) % modulo,
            width = digits as usize
        )
    }

    /// Seconds until the code changes.
    pub fn left(&self, now: u64) -> u64 {
        let period = self.period.max(1);
        period - now % period
    }
}

/// RFC 4648 base32, case and spaces ignored, padding optional.
pub fn base32(text: &str) -> Option<Vec<u8>> {
    let mut bits: u64 = 0;
    let mut count = 0u32;
    let mut out = Vec::new();
    for c in text.chars().filter(|c| !c.is_whitespace() && *c != '-') {
        if c == '=' {
            break;
        }
        let value = match c.to_ascii_uppercase() {
            letter @ 'A'..='Z' => letter as u64 - 'A' as u64,
            digit @ '2'..='7' => digit as u64 - '2' as u64 + 26,
            _ => return None,
        };
        bits = (bits << 5) | value;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

/// `%41` as `A` in a URL's parameter.
fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                at += 3;
            }
            (b'+', _) => {
                out.push(b' ');
                at += 1;
            }
            (byte, _) => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A base32 secret, or an `otpauth://totp/...` URL with its `secret`,
/// `algorithm`, `digits` and `period`. The error never quotes the text.
pub fn parse(text: &str) -> Result<Totp, &'static str> {
    let text = text.trim();
    let mut totp = Totp {
        key: Vec::new(),
        algorithm: Algorithm::Sha1,
        digits: 6,
        period: 30,
    };
    let Some(rest) = text.strip_prefix("otpauth://") else {
        totp.key = base32(text).ok_or("the secret is not base32 (letters A-Z and digits 2-7)")?;
        return Ok(totp);
    };
    let Some(query) = rest
        .strip_prefix("totp/")
        .and_then(|rest| rest.split_once('?'))
    else {
        return Err("only otpauth://totp/ URLs with a secret are codes of this kind");
    };
    for pair in query.1.split('&') {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        let value = unescape(value);
        match name.to_ascii_lowercase().as_str() {
            "secret" => {
                totp.key = base32(&value)
                    .ok_or("the secret is not base32 (letters A-Z and digits 2-7)")?;
            }
            "algorithm" => {
                totp.algorithm = match value.to_ascii_uppercase().as_str() {
                    "SHA1" => Algorithm::Sha1,
                    "SHA256" => Algorithm::Sha256,
                    "SHA512" => Algorithm::Sha512,
                    _ => return Err("the algorithm is not SHA1, SHA256 or SHA512"),
                }
            }
            "digits" => {
                totp.digits = value
                    .parse()
                    .ok()
                    .filter(|digits| (6..=10).contains(digits))
                    .ok_or("digits is a number from 6 to 10")?;
            }
            "period" => {
                totp.period = value
                    .parse()
                    .ok()
                    .filter(|period| *period > 0)
                    .ok_or("period is a number of seconds")?;
            }
            _ => {}
        }
    }
    match totp.key.is_empty() {
        true => Err("the URL has no secret"),
        false => Ok(totp),
    }
}

/// `github` as the `[secrets]` name `OTP_GITHUB`; `None` for a name that
/// is not letters, digits, `-`, `_` or `.`.
pub fn secret_name(name: &str) -> Option<String> {
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    valid.then(|| {
        let upper: String = name
            .chars()
            .map(|c| match c.is_ascii_alphanumeric() {
                true => c.to_ascii_uppercase(),
                false => '_',
            })
            .collect();
        format!("{PREFIX}{upper}")
    })
}

/// The names `otp` knows: the `[secrets]` entries named `OTP_...`, as
/// typed (`OTP_GITHUB` is `github`).
fn names(shell: &Shell) -> Vec<String> {
    let mut found: Vec<String> = shell
        .config
        .section("secrets")
        .into_iter()
        .flat_map(|table| table.keys())
        .filter_map(|key| key.strip_prefix(PREFIX))
        .filter(|rest| !rest.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    found.sort();
    found
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default()
}

/// Where the secrets go, and the command that reads one back.
enum Store {
    Pass(PathBuf),
    Keyring(PathBuf),
}

impl Store {
    fn find(shell: &mut Shell) -> Option<Store> {
        let home = hzksh_api::Shell::var(shell, "HOME").unwrap_or_default();
        let pass_dir = hzksh_api::Shell::var(shell, "PASSWORD_STORE_DIR")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(&home).join(".password-store"));
        if pass_dir.is_dir()
            && let Some(pass) = shell.find_executable("pass")
        {
            return Some(Store::Pass(pass));
        }
        shell.find_executable("secret-tool").map(Store::Keyring)
    }

    /// The program and its arguments that save `name`, given the value on
    /// stdin, and the command line `[secrets]` reads it back with.
    fn commands(&self, name: &str) -> (PathBuf, Vec<String>, String) {
        match self {
            Store::Pass(pass) => (
                pass.clone(),
                ["insert", "-m", "-f", &format!("hzksh/otp/{name}")]
                    .map(str::to_owned)
                    .to_vec(),
                format!("pass show hzksh/otp/{name}"),
            ),
            Store::Keyring(tool) => (
                tool.clone(),
                [
                    "store",
                    "--label",
                    &format!("hzksh otp {name}"),
                    "hzksh-otp",
                    name,
                ]
                .map(str::to_owned)
                .to_vec(),
                format!("secret-tool lookup hzksh-otp {name}"),
            ),
        }
    }
}

/// The secret as an `otpauth://` URL, so the algorithm, digits and period
/// are kept with it.
fn url(name: &str, totp: &Totp) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut secret = String::new();
    let mut bits: u64 = 0;
    let mut count = 0u32;
    for byte in &totp.key {
        bits = (bits << 8) | u64::from(*byte);
        count += 8;
        while count >= 5 {
            count -= 5;
            secret.push(ALPHABET[((bits >> count) & 31) as usize] as char);
        }
        bits &= (1 << count) - 1;
    }
    if count > 0 {
        secret.push(ALPHABET[((bits << (5 - count)) & 31) as usize] as char);
    }
    let algorithm = match totp.algorithm {
        Algorithm::Sha256 => "SHA256",
        Algorithm::Sha512 => "SHA512",
        _ => "SHA1",
    };
    format!(
        "otpauth://totp/{name}?secret={secret}&algorithm={algorithm}&digits={}&period={}",
        totp.digits, totp.period
    )
}

/// Reads the secret, one line: on a terminal without showing it, as
/// `ask --secret` does.
fn read_secret(io: &mut StdIo) -> Result<Option<String>, ShellError> {
    let terminal = crate::picker::at_terminal(io);
    if terminal {
        let prompt = crate::i18n::tr("secret (base32 or otpauth:// URL, not shown): ");
        write!(io.stderr, "{prompt}").map_err(io_error)?;
        io.stderr.flush().map_err(io_error)?;
    }
    let typed = {
        let fd = super::ask::fd_of(&io.streams.0[0], 0);
        let _mode = terminal.then(|| super::flow::TerminalMode::new(fd, false, true));
        super::ask::answer_line(&mut io.stdin)
    };
    if terminal {
        writeln!(io.stderr).map_err(io_error)?;
    }
    Ok(typed)
}

fn add(shell: &mut Shell, name: &str, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(key) = secret_name(name) else {
        return Err(ShellError::new(
            OTP_USAGE,
            crate::i18n::tr(&format!(
                "otp: {name}: a name is letters, digits, -, _ and ."
            ))
            .into_owned(),
        ));
    };
    let Some(store) = Store::find(shell) else {
        return Err(ShellError::new(
            OTP_STORE,
            crate::i18n::tr(
                "otp: no place to keep the secret: install pass (with pass init) or secret-tool (libsecret-tools)",
            )
            .into_owned(),
        ));
    };
    let Some(secret) = read_secret(io)? else {
        return Ok(1);
    };
    let totp = parse(&secret).map_err(|why| {
        ShellError::new(
            OTP_INVALID,
            crate::i18n::tr(&format!("otp: {why}")).into_owned(),
        )
    })?;
    let id = name.to_ascii_lowercase();
    let (program, args, lookup) = store.commands(&id);
    let saved = std::process::Command::new(&program)
        .args(&args)
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .spawn()
        .and_then(|mut child| {
            if let Some(mut stdin) = child.stdin.take() {
                stdin.write_all(url(&id, &totp).as_bytes())?;
            }
            child.wait()
        });
    if !saved.is_ok_and(|status| status.success()) {
        return Err(ShellError::new(
            OTP_STORE,
            crate::i18n::tr(&format!(
                "otp: {} did not keep the secret; nothing changed",
                program.display()
            ))
            .into_owned(),
        ));
    }
    let Some(file) =
        crate::config::config_dir(&|name| shell.var(name)).map(|dir| dir.join("config.toml"))
    else {
        return Err(ShellError::new(
            OTP_STORE,
            crate::i18n::tr("otp: HOME is not set").into_owned(),
        ));
    };
    let source =
        std::fs::read_to_string(&file).unwrap_or_else(|_| crate::config::DEFAULT_CONFIG.to_owned());
    let value = toml::Value::String(lookup);
    let (text, _) = crate::cli::config::set_in(&source, "secrets", &key, &value);
    crate::cli::config::save(&file, &text)?;
    // This shell knows it now, without a reload.
    if let Some(secrets) = shell
        .config
        .table
        .entry("secrets")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()))
        .as_table_mut()
    {
        secrets.insert(key.clone(), value);
    }
    shell.vault.forget(&key);
    writeln!(
        io.stdout,
        "{}",
        crate::i18n::tr(&format!("otp: saved {id}; otp {id} shows its code"))
    )
    .map_err(io_error)?;
    Ok(0)
}

fn show(shell: &mut Shell, name: &str, copy: bool, io: &mut StdIo) -> Result<i32, ShellError> {
    let Some(key) = secret_name(name) else {
        return Err(ShellError::new(OTP_USAGE, USAGE));
    };
    let known = shell
        .config
        .section("secrets")
        .is_some_and(|table| table.contains_key(&key));
    if !known {
        return Err(ShellError::new(
            crate::vault::SECRET_UNKNOWN,
            crate::i18n::tr(&format!(
                "otp: no code named {name}: otp add {name} keeps one"
            ))
            .into_owned(),
        ));
    }
    let secret = crate::vault::value(shell, &key)?;
    let totp = parse(&secret).map_err(|why| {
        ShellError::new(
            OTP_INVALID,
            crate::i18n::tr(&format!("otp: {name}: {why}")).into_owned(),
        )
    })?;
    let now = now();
    let code = totp.code(now);
    if copy && !crate::calc::copy(shell, &code) {
        writeln!(
            io.stderr,
            "{}",
            crate::i18n::tr("otp: could not copy: the clipboard plugin is off")
        )
        .map_err(io_error)?;
    }
    if !crate::picker::at_terminal(io) {
        writeln!(io.stdout, "{code}").map_err(io_error)?;
        return Ok(0);
    }
    let (head, tail) = code.split_at(code.len() / 2);
    let left = crate::i18n::tr(&format!("{}s left", totp.left(now))).into_owned();
    let copied = match copy {
        true => format!(" · {}", crate::i18n::tr("copied")),
        false => String::new(),
    };
    writeln!(io.stdout, "{head} {tail}  ({left}{copied})").map_err(io_error)?;
    Ok(0)
}

pub fn otp(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut copy = false;
    let mut words = Vec::new();
    for arg in &args[1..] {
        match arg.as_str() {
            "-c" | "--copy" => copy = true,
            flag if flag.starts_with('-') => return Err(ShellError::new(OTP_USAGE, USAGE)),
            word => words.push(word),
        }
    }
    match words.as_slice() {
        ["add", name] => add(shell, name, io),
        ["add", ..] => Err(ShellError::new(
            OTP_USAGE,
            crate::i18n::tr(
                "usage: otp add NAME (the secret is asked for, so it stays out of the history)",
            )
            .into_owned(),
        )),
        [name] => show(shell, name, copy, io),
        [] => pick(shell, copy, io),
        _ => Err(ShellError::new(OTP_USAGE, USAGE)),
    }
}

fn pick(shell: &mut Shell, copy: bool, io: &mut StdIo) -> Result<i32, ShellError> {
    let names = names(shell);
    if !crate::picker::at_terminal(io) {
        for name in &names {
            writeln!(io.stdout, "{name}").map_err(io_error)?;
        }
        return Ok(0);
    }
    if names.is_empty() {
        writeln!(
            io.stdout,
            "{}",
            crate::i18n::tr("otp: no codes yet: otp add NAME keeps one")
        )
        .map_err(io_error)?;
        return Ok(1);
    }
    let pick = hzksh_api::Pick {
        title: "otp".to_owned(),
        items: names
            .into_iter()
            .map(|name| hzksh_api::PickItem {
                value: name,
                detail: String::new(),
                tags: 0,
            })
            .collect(),
        ..hzksh_api::Pick::default()
    };
    let cwd = shell.cwd.clone();
    let Some(name) = crate::picker::run(pick, &cwd).and_then(|names| names.into_iter().next())
    else {
        return Ok(1);
    };
    show(shell, &name, copy, io)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6238, appendix B: 8 digits, 30 seconds, one seed per algorithm.
    #[test]
    fn the_codes_of_rfc_6238() {
        let seeds = [
            (Algorithm::Sha1, "12345678901234567890".to_owned()),
            (
                Algorithm::Sha256,
                "12345678901234567890123456789012".to_owned(),
            ),
            (
                Algorithm::Sha512,
                "1234567890123456789012345678901234567890123456789012345678901234".to_owned(),
            ),
        ];
        let expected: [(u64, [&str; 3]); 6] = [
            (59, ["94287082", "46119246", "90693936"]),
            (1_111_111_109, ["07081804", "68084774", "25091201"]),
            (1_111_111_111, ["14050471", "67062674", "99943326"]),
            (1_234_567_890, ["89005924", "91819424", "93441116"]),
            (2_000_000_000, ["69279037", "90698825", "38618901"]),
            (20_000_000_000, ["65353130", "77737706", "47863826"]),
        ];
        for (time, codes) in expected {
            for ((algorithm, seed), code) in seeds.iter().zip(codes) {
                let totp = Totp {
                    key: seed.as_bytes().to_vec(),
                    algorithm: *algorithm,
                    digits: 8,
                    period: 30,
                };
                assert_eq!(totp.code(time), code, "{algorithm:?} at {time}");
            }
        }
    }

    /// RFC 2202 and RFC 4231, test case 6: a key longer than the block.
    #[test]
    fn hmac_hashes_a_long_key_first() {
        let hex = |bytes: Vec<u8>| -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() };
        let key = [0xaa_u8; 131];
        let message = b"Test Using Larger Than Block-Size Key - Hash Key First";
        assert_eq!(
            hex(hmac(Algorithm::Sha256, &key, message)),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
        assert_eq!(
            hex(hmac(Algorithm::Sha1, &[0xaa; 80], message)),
            "aa4ae5e15272d00e95705637ce8a3b55ed402112"
        );
        assert_eq!(
            hex(hmac(Algorithm::Sha512, &key, message)),
            "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598"
        );
    }

    #[test]
    fn secrets_come_as_base32_or_otpauth_urls() {
        assert_eq!(base32("JBSW Y3DP"), Some(b"Hello".to_vec()));
        assert_eq!(base32("jbswy3dp======"), Some(b"Hello".to_vec()));
        assert_eq!(base32("not base32!"), None);
        let totp = parse(
            "otpauth://totp/GitHub:me%40example.com?secret=JBSWY3DPEHPK3PXP&issuer=GitHub&algorithm=SHA256&digits=8&period=60",
        )
        .unwrap();
        assert_eq!(totp.algorithm, Algorithm::Sha256);
        assert_eq!((totp.digits, totp.period), (8, 60));
        assert_eq!(totp.key, base32("JBSWY3DPEHPK3PXP").unwrap());
        assert_eq!(parse(" JBSWY3DPEHPK3PXP\n").unwrap().digits, 6);
        assert!(parse("otpauth://hotp/x?secret=JBSWY3DP&counter=1").is_err());
        assert!(parse("otpauth://totp/x?issuer=y").is_err());
        let error = parse("my-password-123").unwrap_err();
        assert!(!error.contains("my-password"));
    }

    #[test]
    fn the_url_kept_gives_the_same_codes() {
        let totp =
            parse("otpauth://totp/x?secret=GEZDGNBVGY3TQOJQ&algorithm=SHA512&digits=7").unwrap();
        let kept = url("github", &totp);
        assert_eq!(
            kept,
            "otpauth://totp/github?secret=GEZDGNBVGY3TQOJQ&algorithm=SHA512&digits=7&period=30"
        );
        assert_eq!(parse(&kept).unwrap(), totp);
        assert_eq!(totp.left(59), 1);
        assert_eq!(totp.left(60), 30);
    }

    #[test]
    fn names_become_secret_names() {
        assert_eq!(secret_name("github").as_deref(), Some("OTP_GITHUB"));
        assert_eq!(
            secret_name("my-bank.com").as_deref(),
            Some("OTP_MY_BANK_COM")
        );
        assert_eq!(secret_name("a b"), None);
        assert_eq!(secret_name(""), None);
    }
}
