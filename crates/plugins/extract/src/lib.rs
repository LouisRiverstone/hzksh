//! `extract [-r] <archive>...`: unpacks tar (plain, gz, bz2, xz, zst), zip
//! (and jar, apk, whl...) and single compressed files in-process; rar and
//! 7z go to `unrar`/`7z` when installed. An archive with one top-level entry
//! lands as that entry; anything else lands in a folder named after it.
//! `-r` deletes the archive once extracted.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::hash_map::RandomState;
use std::fs::File;
use std::hash::{BuildHasher, Hasher};
use std::io::{BufReader, ErrorKind, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell, process};

const EXTRACT_UNSUPPORTED: &str = "EXTRACT_UNSUPPORTED";
const EXTRACT_FAILED: &str = "EXTRACT_FAILED";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Tar(Codec),
    /// One compressed file (`notes.txt.gz`).
    Single(Codec),
    Zip,
    /// Handed to an installed program: (program, args before the file).
    External(&'static str, &'static [&'static str]),
}

const ZIP_LIKE: [&str; 12] = [
    ".zip", ".jar", ".war", ".ear", ".apk", ".aar", ".xpi", ".whl", ".ipa", ".crx", ".vsix",
    ".nupkg",
];

/// Format and the name without its archive suffix.
pub fn detect(name: &str) -> Option<(Format, String)> {
    let lower = name.to_lowercase();
    let table: [(&str, Format); 18] = [
        (".tar.gz", Format::Tar(Codec::Gzip)),
        (".tgz", Format::Tar(Codec::Gzip)),
        (".tar.bz2", Format::Tar(Codec::Bzip2)),
        (".tbz2", Format::Tar(Codec::Bzip2)),
        (".tbz", Format::Tar(Codec::Bzip2)),
        (".tar.xz", Format::Tar(Codec::Xz)),
        (".txz", Format::Tar(Codec::Xz)),
        (".tar.zst", Format::Tar(Codec::Zstd)),
        (".tzst", Format::Tar(Codec::Zstd)),
        (".tar", Format::Tar(Codec::None)),
        (".gz", Format::Single(Codec::Gzip)),
        (".bz2", Format::Single(Codec::Bzip2)),
        (".xz", Format::Single(Codec::Xz)),
        (".zst", Format::Single(Codec::Zstd)),
        (".rar", Format::External("unrar", &["x", "-o-"])),
        (".7z", Format::External("7z", &["x"])),
        (".zip", Format::Zip),
        (".jar", Format::Zip),
    ];
    let found = table
        .iter()
        .find(|(suffix, _)| lower.ends_with(suffix))
        .map(|(suffix, format)| (suffix.len(), *format))
        .or_else(|| {
            ZIP_LIKE
                .iter()
                .find(|s| lower.ends_with(*s))
                .map(|s| (s.len(), Format::Zip))
        });
    let (suffix_len, format) = found?;
    let stem = &name[..name.len() - suffix_len];
    (!stem.is_empty()).then(|| (format, stem.to_owned()))
}

fn failed(file: &Path, error: impl std::fmt::Display) -> PluginError {
    PluginError::new(EXTRACT_FAILED, format!("{}: {error}", file.display()))
}

fn decoder(codec: Codec, file: &Path) -> Result<Box<dyn Read>, PluginError> {
    let input = BufReader::new(File::open(file).map_err(|e| failed(file, e))?);
    Ok(match codec {
        Codec::None => Box::new(input),
        Codec::Gzip => Box::new(flate2::read::MultiGzDecoder::new(input)),
        Codec::Bzip2 => Box::new(bzip2::read::MultiBzDecoder::new(input)),
        Codec::Xz => Box::new(lzma_rust2::XzReader::new(input, true)),
        Codec::Zstd => Box::new(
            zstd::Decoder::new(File::open(file).map_err(|e| failed(file, e))?)
                .map_err(|e| failed(file, e))?,
        ),
    })
}

/// Something is at `path`, a link that leads nowhere included.
fn taken(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// `name`, or `name-1`, `name-2`... whichever does not exist yet.
fn free_name(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !taken(&first) {
        return first;
    }
    (1..)
        .map(|n| dir.join(format!("{name}-{n}")))
        .find(|candidate| !taken(candidate))
        .unwrap_or(first)
}

/// Unzips entry by entry: names that would escape the target and symlinks
/// are skipped, so a hostile archive cannot write outside it.
fn unzip(file: &Path, into: &Path, umask: u32) -> Result<(), PluginError> {
    let input = File::open(file).map_err(|e| failed(file, e))?;
    let mut archive = zip::ZipArchive::new(input).map_err(|e| failed(file, e))?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| failed(file, e))?;
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        if entry.is_symlink() {
            continue;
        }
        let target = into.join(relative);
        if entry.is_dir() {
            std::fs::create_dir_all(&target).map_err(|e| failed(file, e))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| failed(file, e))?;
        }
        let mut out = File::create(&target).map_err(|e| failed(file, e))?;
        std::io::copy(&mut entry, &mut out).map_err(|e| failed(file, e))?;
        if let Some(mode) = entry.unix_mode() {
            let _ = std::fs::set_permissions(
                &target,
                std::fs::Permissions::from_mode(mode & 0o777 & !umask),
            );
        }
    }
    Ok(())
}

/// A new folder in `cwd` only you can open: never one (or a link) that was
/// already there.
fn scratch_dir(cwd: &Path, stem: &str) -> std::io::Result<PathBuf> {
    let base = format!(".{stem}.extracting-{}", std::process::id());
    let mut scratch = cwd.join(&base);
    let mut tries = 0;
    loop {
        match std::fs::DirBuilder::new().mode(0o700).create(&scratch) {
            Ok(()) => return Ok(scratch),
            Err(error) if error.kind() == ErrorKind::AlreadyExists && tries < 16 => {
                tries += 1;
                let random = RandomState::new().build_hasher().finish();
                scratch = cwd.join(format!("{base}-{random:016x}"));
            }
            Err(error) => return Err(error),
        }
    }
}

/// The umask, read off a file made inside `dir`: what `tar` and `unzip`
/// take from the modes an archive asks for.
fn umask_in(dir: &Path) -> std::io::Result<u32> {
    let probe = dir.join(".umask");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o777)
        .open(&probe)?;
    let mode = file.metadata()?.permissions().mode();
    std::fs::remove_file(probe)?;
    Ok(0o777 & !mode)
}

/// Extracts into a scratch folder next to the archive, then moves the
/// result into place.
fn unpack(file: &Path, format: Format, stem: &str, cwd: &Path) -> Result<PathBuf, PluginError> {
    let scratch = scratch_dir(cwd, stem).map_err(|e| failed(file, e))?;
    let result = umask_in(&scratch)
        .map_err(|e| failed(file, e))
        .and_then(|umask| {
            match format {
                Format::Tar(codec) => {
                    let mut archive = tar::Archive::new(decoder(codec, file)?);
                    // As GNU tar for a user who is not root: no set-id or
                    // sticky bits, and the umask applies.
                    archive.set_preserve_permissions(false);
                    archive.set_mask(umask);
                    archive.unpack(&scratch).map_err(|e| failed(file, e))
                }
                Format::Zip => unzip(file, &scratch, umask),
                Format::Single(_) | Format::External(..) => Ok(()),
            }?;
            Ok(umask)
        });
    let umask = match result {
        Ok(umask) => umask,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(error);
        }
    };
    let entries: Vec<PathBuf> = std::fs::read_dir(&scratch)
        .map_err(|e| failed(file, e))?
        .flatten()
        .map(|e| e.path())
        .collect();
    if let [only] = entries.as_slice()
        && let Some(name) = only.file_name()
        && !taken(&cwd.join(name))
    {
        let target = cwd.join(name);
        std::fs::rename(only, &target).map_err(|e| failed(file, e))?;
        let _ = std::fs::remove_dir(&scratch);
        return Ok(target);
    }
    let target = free_name(cwd, stem);
    std::fs::rename(&scratch, &target).map_err(|e| failed(file, e))?;
    // The scratch folder was private; the result is an ordinary one.
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o777 & !umask))
        .map_err(|e| failed(file, e))?;
    Ok(target)
}

fn decompress(file: &Path, codec: Codec, stem: &str, cwd: &Path) -> Result<PathBuf, PluginError> {
    let target = free_name(cwd, stem);
    let mut input = decoder(codec, file)?;
    let mut output = File::create_new(&target).map_err(|e| failed(file, e))?;
    if let Err(error) = std::io::copy(&mut input, &mut output) {
        let _ = std::fs::remove_file(&target);
        return Err(failed(file, error));
    }
    Ok(target)
}

pub fn extract(file: &Path, cwd: &Path, shell: &dyn Shell) -> Result<PathBuf, PluginError> {
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let Some((format, stem)) = detect(&name) else {
        return Err(PluginError::new(
            EXTRACT_UNSUPPORTED,
            format!("{name}: unknown archive type"),
        ));
    };
    match format {
        Format::Single(codec) => decompress(file, codec, &stem, cwd),
        Format::External(program, args) => {
            let Some(mut command) = process(shell, program) else {
                return Err(PluginError::new(
                    EXTRACT_UNSUPPORTED,
                    format!("{name}: needs {program}"),
                ));
            };
            let target = free_name(cwd, &stem);
            std::fs::create_dir(&target).map_err(|e| failed(file, e))?;
            let status = command.args(args).arg(file).current_dir(&target).status();
            match status {
                Ok(status) if status.success() => Ok(target),
                Ok(status) => Err(failed(file, format!("{program} exited with {status}"))),
                Err(error) => Err(failed(file, error)),
            }
        }
        Format::Tar(_) | Format::Zip => unpack(file, format, &stem, cwd),
    }
}

pub struct Extract;

impl Plugin for Extract {
    fn name(&self) -> &'static str {
        "extract"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("extract", ExtractCommand);
        registry.alias("x", "extract");
        Ok(())
    }
}

struct ExtractCommand;

fn io_error(error: std::io::Error) -> PluginError {
    PluginError::new("IO_ERROR", error.to_string())
}

impl Command for ExtractCommand {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let remove = args.iter().any(|a| a == "-r" || a == "--remove");
        let files: Vec<&String> = args
            .iter()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .collect();
        if files.is_empty() {
            writeln!(io.stderr, "usage: extract [-r|--remove] <archive>...").map_err(io_error)?;
            return Ok(2);
        }
        let cwd = shell.cwd().to_owned();
        let mut status = 0;
        for name in files {
            let file = cwd.join(name);
            match extract(&file, &cwd, shell) {
                Ok(target) => {
                    let shown = target.strip_prefix(&cwd).unwrap_or(&target);
                    writeln!(io.stdout, "extract: {name} → {}", shown.display())
                        .map_err(io_error)?;
                    if remove {
                        let _ = std::fs::remove_file(&file);
                    }
                }
                Err(error) => {
                    writeln!(io.stderr, "extract: {}", error.message).map_err(io_error)?;
                    status = 1;
                }
            }
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests;
