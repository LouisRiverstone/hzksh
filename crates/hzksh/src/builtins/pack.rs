//! `pack OUT SOURCE...` (the other way from `extract`), `checksum`,
//! `uuid` and `genpass`.
//!
//! `pack` picks the format by the name it writes and runs the programs
//! that make it (`tar` with `gzip`, `bzip2`, `xz` or `zstd`, `zip`, `7z`),
//! naming at once the ones that are not installed.

use std::io::Write;
use std::path::{Path, PathBuf};

use hzksh_api::ui::{Colors, Role};

use super::io_error;
use crate::ShellError;
use crate::digest::{self, Algorithm};
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const PACK_USAGE: &str = "usage: pack OUT.(tar.gz|tar.zst|tar.xz|tar.bz2|tar|zip|7z) SOURCE...";
const CHECKSUM_USAGE: &str = "usage: checksum [-a md5|sha1|sha256|sha512] FILE... [EXPECTED]";
const GENPASS_USAGE: &str = "usage: genpass [-n LENGTH] [--words] [-c]";

fn usage(text: &'static str) -> ShellError {
    ShellError::new("BUILTIN_USAGE", text)
}

/// The programs a format needs (any one of each group) and the command
/// line before the output name and the sources.
fn recipe(out: &str) -> Option<(Vec<&'static [&'static str]>, Vec<&'static str>)> {
    let lower = out.to_lowercase();
    let tar = |compressor: &'static [&'static str], flags: &'static str| {
        let mut needs: Vec<&'static [&'static str]> = vec![&["tar"]];
        if !compressor.is_empty() {
            needs.push(compressor);
        }
        Some((needs, vec!["tar", flags]))
    };
    let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| lower.ends_with(suffix));
    match () {
        () if ends(&[".tar.gz", ".tgz"]) => tar(&["gzip"], "-czf"),
        () if ends(&[".tar.bz2", ".tbz2", ".tbz"]) => tar(&["bzip2"], "-cjf"),
        () if ends(&[".tar.xz", ".txz"]) => tar(&["xz"], "-cJf"),
        () if ends(&[".tar.zst", ".tzst"]) => {
            Some((vec![&["tar"], &["zstd"]], vec!["tar", "--zstd", "-cf"]))
        }
        () if ends(&[".tar"]) => tar(&[], "-cf"),
        () if ends(&[".zip"]) => Some((vec![&["zip"]], vec!["zip", "-q", "-r", "-y"])),
        () if ends(&[".7z"]) => {
            Some((vec![&["7z", "7zz", "7za"]], vec!["7z", "a", "-bd", "-bso0"]))
        }
        () => None,
    }
}

fn find(shell: &Shell, program: &str) -> Option<PathBuf> {
    let path = shell.var("PATH").unwrap_or_default();
    crate::exec::path_hash::search_all(program, &path)
        .into_iter()
        .next()
}

pub fn pack(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (Some(out), Some(_)) = (args.get(1), args.get(2)) else {
        return Err(usage(PACK_USAGE));
    };
    let Some((needs, line)) = recipe(out) else {
        let why = tr("unknown archive type");
        writeln!(io.stderr, "pack: {out}: {why}").map_err(io_error)?;
        return Ok(2);
    };
    let target = super::trash::absolute(&shell.cwd, out);
    if target.symlink_metadata().is_ok() {
        let why = tr(&format!("{out} exists already")).into_owned();
        writeln!(io.stderr, "pack: {why}").map_err(io_error)?;
        return Ok(1);
    }
    let sources = &args[2..];
    if let Some(missing) = sources.iter().find(|source| {
        super::trash::absolute(&shell.cwd, source)
            .symlink_metadata()
            .is_err()
    }) {
        writeln!(
            io.stderr,
            "pack: {missing}: {}",
            tr("No such file or directory")
        )
        .map_err(io_error)?;
        return Ok(1);
    }
    let mut found = Vec::new();
    let mut missing = Vec::new();
    for group in &needs {
        match group.iter().find_map(|program| find(shell, program)) {
            Some(path) => found.push(path),
            None => missing.push(group.join(" or ")),
        }
    }
    if !missing.is_empty() {
        let why = tr(&format!(
            "{out} needs {}, not installed",
            missing.join(", ")
        ))
        .into_owned();
        writeln!(io.stderr, "pack: {why}").map_err(io_error)?;
        return Ok(127);
    }
    let mut command = std::process::Command::new(&found[0]);
    command
        .args(&line[1..])
        .arg(crate::bytes::os(out))
        // `-name` is a name, not an option.
        .args(sources.iter().map(|source| match source.starts_with('-') {
            true => crate::bytes::os(&format!("./{source}")),
            false => crate::bytes::os(source),
        }))
        .env_clear()
        .envs(shell.vars.exported())
        .current_dir(&shell.cwd);
    let shown = format!("{} {out}", line.join(" "));
    let status = crate::exec::jobs::run_foreground(shell, command, &shown);
    match status {
        Ok(Some(0)) => {
            let size = target.metadata().map(|meta| meta.len()).unwrap_or(0);
            let size = crate::images::size_text(size);
            writeln!(io.stdout, "pack: {out} ({size})").map_err(io_error)?;
            Ok(0)
        }
        failed => {
            let _ = std::fs::remove_file(&target);
            let code = match failed {
                Ok(code) => code.unwrap_or(1),
                Err(error) => {
                    writeln!(io.stderr, "pack: {error}").map_err(io_error)?;
                    1
                }
            };
            Ok(if code == 0 { 1 } else { code })
        }
    }
}

/// `abc123  name` or `abc123 *name` lines: the sum listed for `name`.
fn listed(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (sum, rest) = line.trim_end().split_once(char::is_whitespace)?;
        let listed = rest.trim_start().trim_start_matches('*');
        let listed = listed.strip_prefix("./").unwrap_or(listed);
        (listed == name).then(|| sum.to_lowercase())
    })
}

fn is_hex(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn checksum(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut chosen = None;
    let mut words = Vec::new();
    let mut rest = args.iter().skip(1);
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-a" => {
                let name = rest.next().ok_or_else(|| usage(CHECKSUM_USAGE))?;
                chosen = Some(Algorithm::named(name).ok_or_else(|| usage(CHECKSUM_USAGE))?);
            }
            "--md5" | "--sha1" | "--sha256" | "--sha512" => chosen = Algorithm::named(&word[2..]),
            _ => words.push(word.clone()),
        }
    }
    // A last word made of hex digits that is not a file is the sum expected.
    let expected = match words.as_slice() {
        [_, .., last]
            if is_hex(last)
                && super::trash::absolute(&shell.cwd, last)
                    .symlink_metadata()
                    .is_err() =>
        {
            words.pop().map(|sum| sum.to_lowercase())
        }
        _ => None,
    };
    if words.is_empty() {
        return Err(usage(CHECKSUM_USAGE));
    }
    let algorithm = chosen
        .or_else(|| {
            expected
                .as_ref()
                .and_then(|sum| Algorithm::of_length(sum.len()))
        })
        .unwrap_or(Algorithm::Sha256);
    if let Some(sum) = &expected
        && sum.len() != algorithm.hex_length()
    {
        let why = tr(&format!("{sum} is not a sum of that kind")).into_owned();
        writeln!(io.stderr, "checksum: {why}").map_err(io_error)?;
        return Ok(2);
    }
    let mut status = 0;
    for name in &words {
        let path = super::trash::absolute(&shell.cwd, name);
        let sum = match std::fs::File::open(&path)
            .and_then(|mut file| digest::of_reader(algorithm, &mut file))
        {
            Ok(sum) => sum,
            Err(error) => {
                let error = tr(&error.to_string()).into_owned();
                writeln!(io.stderr, "checksum: {name}: {error}").map_err(io_error)?;
                status = 1;
                continue;
            }
        };
        writeln!(io.stdout, "{sum}  {name}").map_err(io_error)?;
        let (want, from) = match &expected {
            Some(want) => (Some(want.clone()), None),
            None => match sums_next_to(&path, algorithm) {
                Some((want, file)) => (Some(want), Some(file)),
                None => (None, None),
            },
        };
        let Some(want) = want else {
            continue;
        };
        let line = match (want == sum, from) {
            (true, None) => tr("matches the sum given").into_owned(),
            (false, None) => tr("DOES NOT MATCH the sum given").into_owned(),
            (true, Some(file)) => tr(&format!("matches {file}")).into_owned(),
            (false, Some(file)) => tr(&format!("DOES NOT MATCH {file}")).into_owned(),
        };
        // Each stream decides by its own output.
        let ok = want == sum;
        let tty = match ok {
            true => io.tty(),
            false => io.stderr_tty(),
        };
        let colors = Colors::new(&*shell, tty && crate::error::no_color_unset());
        let line = verdict_line(name, &line, ok, &colors);
        if ok {
            writeln!(io.stdout, "{line}").map_err(io_error)?;
            continue;
        }
        writeln!(io.stderr, "{line}").map_err(io_error)?;
        status = 1;
    }
    Ok(status)
}

/// `checksum`'s answer for one file: in color, a mark and the theme's Ok or
/// Error; otherwise the text alone.
fn verdict_line(name: &str, line: &str, ok: bool, colors: &Colors) -> String {
    use hzksh_api::icons::{MSG_FAIL, MSG_OK};
    let text = format!("{name}: {line}");
    if !colors.enabled() {
        return text;
    }
    let (glyph, plain) = match ok {
        true => (MSG_OK, "✓"),
        false => (MSG_FAIL, "✗"),
    };
    let icons = crate::theme::current_icons();
    let drawn = icons.render(glyph);
    let mark = if drawn.is_empty() { plain } else { &drawn };
    match ok {
        true => format!("{} {text}", colors.paint(Role::Ok, mark)),
        false => colors.paint(Role::Error, &format!("{mark} {text}")),
    }
}

/// The sum `SHA256SUMS` (or `FILE.sha256`) next to `path` lists for it.
fn sums_next_to(path: &Path, algorithm: Algorithm) -> Option<(String, String)> {
    let parent = path.parent()?;
    let name = crate::bytes::from_os(path.file_name()?);
    let lower = format!("{algorithm:?}").to_lowercase();
    let own = format!("{name}.{lower}");
    if let Ok(text) = std::fs::read_to_string(parent.join(crate::bytes::path(&own))) {
        let sum = text
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_lowercase();
        if sum.len() == algorithm.hex_length() && is_hex(&sum) {
            return Some((sum, own));
        }
    }
    let file = algorithm.sums_file();
    let text = std::fs::read_to_string(parent.join(file)).ok()?;
    listed(&text, &name).map(|sum| (sum, file.to_owned()))
}

/// Bytes from the system's random source.
pub fn random_bytes(count: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = vec![0u8; count];
    #[cfg(target_os = "linux")]
    {
        let mut filled = 0;
        while filled < count {
            let rest = &mut bytes[filled..];
            // SAFETY: getrandom writes at most `rest.len()` bytes into `rest`.
            let got = unsafe { nix::libc::getrandom(rest.as_mut_ptr().cast(), rest.len(), 0) };
            if got < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(error);
            }
            filled += got.unsigned_abs();
        }
    }
    #[cfg(not(target_os = "linux"))]
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut bytes)?;
    Ok(bytes)
}

/// A number below `below`, every one as likely.
fn random_below(below: u32) -> std::io::Result<u32> {
    let zone = u32::MAX - u32::MAX % below;
    loop {
        let bytes = random_bytes(4)?;
        let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if value < zone {
            return Ok(value % below);
        }
    }
}

pub fn uuid(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let count = match args.get(1).map(String::as_str) {
        None => 1,
        Some("-n") => args
            .get(2)
            .and_then(|count| count.parse::<usize>().ok())
            .filter(|count| (1..=10_000).contains(count))
            .ok_or_else(|| usage("usage: uuid [-n COUNT]"))?,
        Some(_) => return Err(usage("usage: uuid [-n COUNT]")),
    };
    for _ in 0..count {
        let mut bytes = random_bytes(16).map_err(io_error)?;
        // Version 4 (random), variant 10.
        bytes[6] = (bytes[6] & 0x0f) | 0x40;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        writeln!(
            io.stdout,
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )
        .map_err(io_error)?;
    }
    Ok(0)
}

const CHARACTERS: &[u8] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789!#%+-.:=?@_~";
const CONSONANTS: &[u8] = b"bdfghjklmnprstvz";
const VOWELS: &[u8] = b"aeiou";

/// A password of `length` characters from letters, digits and symbols
/// that need no quoting in most places.
fn characters(length: usize) -> std::io::Result<String> {
    (0..length)
        .map(|_| {
            let at = random_below(CHARACTERS.len() as u32)?;
            Ok(char::from(CHARACTERS[at as usize]))
        })
        .collect()
}

/// `count` made-up words of three syllables joined by `-`: about 19 bits
/// each, easy to read out and type.
fn words(count: usize) -> std::io::Result<String> {
    let mut out = Vec::new();
    for _ in 0..count {
        let mut word = String::new();
        for _ in 0..3 {
            let consonant = random_below(CONSONANTS.len() as u32)? as usize;
            let vowel = random_below(VOWELS.len() as u32)? as usize;
            word.push(char::from(CONSONANTS[consonant]));
            word.push(char::from(VOWELS[vowel]));
        }
        out.push(word);
    }
    Ok(out.join("-"))
}

pub fn genpass(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let mut length = None;
    let mut by_words = false;
    let mut copy = false;
    let mut rest = args.iter().skip(1);
    while let Some(word) = rest.next() {
        match word.as_str() {
            "-n" => {
                let value = rest.next().and_then(|value| value.parse::<usize>().ok());
                length = Some(
                    value
                        .filter(|value| (1..=1024).contains(value))
                        .ok_or_else(|| usage(GENPASS_USAGE))?,
                );
            }
            "-w" | "--words" => by_words = true,
            "-c" | "--copy" => copy = true,
            _ => return Err(usage(GENPASS_USAGE)),
        }
    }
    let made = match by_words {
        true => words(length.unwrap_or(5)),
        false => characters(length.unwrap_or(24)),
    };
    let password = made.map_err(io_error)?;
    // Copied, it stays off the screen.
    if copy && crate::calc::copy(shell, &password) {
        writeln!(io.stderr, "{}", tr("copied to the clipboard")).map_err(io_error)?;
        return Ok(0);
    }
    if copy {
        writeln!(
            io.stderr,
            "genpass: {}",
            tr("could not copy to the clipboard")
        )
        .map_err(io_error)?;
    }
    writeln!(io.stdout, "{password}").map_err(io_error)?;
    Ok(0)
}

#[cfg(test)]
mod tests;
