use std::io::Write;
use std::path::Path;

use super::*;

struct NoShell(PathBuf);

impl Shell for NoShell {
    fn cwd(&self) -> &Path {
        &self.0
    }
    fn chdir(&mut self, _: &Path) -> Result<(), PluginError> {
        Ok(())
    }
    fn var(&self, _: &str) -> Option<String> {
        None
    }
    fn set_var(&mut self, _: &str, _: &str, _: bool) {}
    fn unset_var(&mut self, _: &str) {}
    fn last_status(&self) -> i32 {
        0
    }
    fn history(&self, _: usize) -> Vec<String> {
        Vec::new()
    }
    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

fn workdir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hzksh-extract-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn tar_gz(path: &Path, files: &[(&str, &str)]) {
    let out = File::create(path).unwrap();
    let gz = flate2::write::GzEncoder::new(out, flate2::Compression::fast());
    let mut builder = tar::Builder::new(gz);
    for (name, body) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(body.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        builder
            .append_data(&mut header, name, body.as_bytes())
            .unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap();
}

#[test]
fn detects_formats_and_stems() {
    assert_eq!(
        detect("a.tar.gz"),
        Some((Format::Tar(Codec::Gzip), "a".into()))
    );
    assert_eq!(
        detect("A.TGZ"),
        Some((Format::Tar(Codec::Gzip), "A".into()))
    );
    assert_eq!(
        detect("notes.txt.zst"),
        Some((Format::Single(Codec::Zstd), "notes.txt".into()))
    );
    assert_eq!(detect("app.apk"), Some((Format::Zip, "app".into())));
    assert_eq!(detect("x.7z").map(|d| d.1), Some("x".into()));
    assert_eq!(detect("readme"), None);
    assert_eq!(detect(".gz"), None);
}

#[test]
fn single_top_level_folder_lands_as_is() {
    let dir = workdir("single");
    tar_gz(
        &dir.join("proj.tar.gz"),
        &[("proj-1.0/a.txt", "a"), ("proj-1.0/b/c.txt", "c")],
    );
    let target = extract(&dir.join("proj.tar.gz"), &dir, &NoShell(dir.clone())).unwrap();
    assert_eq!(target, dir.join("proj-1.0"));
    assert_eq!(
        std::fs::read_to_string(dir.join("proj-1.0/b/c.txt")).unwrap(),
        "c"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("extracting"))
        .collect();
    assert!(leftovers.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loose_files_get_their_own_folder() {
    let dir = workdir("loose");
    tar_gz(&dir.join("bundle.tgz"), &[("a.txt", "a"), ("b.txt", "b")]);
    let shell = NoShell(dir.clone());
    assert_eq!(
        extract(&dir.join("bundle.tgz"), &dir, &shell).unwrap(),
        dir.join("bundle")
    );
    assert_eq!(
        extract(&dir.join("bundle.tgz"), &dir, &shell).unwrap(),
        dir.join("bundle-1")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn zip_entries_cannot_escape() {
    let dir = workdir("zip");
    let mut writer = zip::ZipWriter::new(File::create(dir.join("evil.zip")).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    writer.start_file("../escaped.txt", options).unwrap();
    writer.write_all(b"x").unwrap();
    writer.start_file("ok/inside.txt", options).unwrap();
    writer.write_all(b"fine").unwrap();
    writer.finish().unwrap();
    let inner = dir.join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    std::fs::rename(dir.join("evil.zip"), inner.join("evil.zip")).unwrap();

    let target = extract(&inner.join("evil.zip"), &inner, &NoShell(inner.clone())).unwrap();
    assert_eq!(target, inner.join("ok"));
    assert!(!dir.join("escaped.txt").exists());
    assert_eq!(
        std::fs::read_to_string(inner.join("ok/inside.txt")).unwrap(),
        "fine"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn single_compressed_file_and_bad_input() {
    let dir = workdir("gz");
    let mut gz = flate2::write::GzEncoder::new(
        File::create(dir.join("n.txt.gz")).unwrap(),
        flate2::Compression::fast(),
    );
    gz.write_all(b"hello").unwrap();
    gz.finish().unwrap();
    let shell = NoShell(dir.clone());
    assert_eq!(
        extract(&dir.join("n.txt.gz"), &dir, &shell).unwrap(),
        dir.join("n.txt")
    );
    assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "hello");

    std::fs::write(dir.join("broken.tar.xz"), b"not xz").unwrap();
    let error = extract(&dir.join("broken.tar.xz"), &dir, &shell).unwrap_err();
    assert_eq!(error.code, EXTRACT_FAILED);
    assert_eq!(
        extract(&dir.join("x.doc"), &dir, &shell).unwrap_err().code,
        EXTRACT_UNSUPPORTED
    );
    std::fs::remove_dir_all(dir).unwrap();
}
