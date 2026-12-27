//! `new FILE...`: makes each file from a template chosen by its name
//! (`Dockerfile`, `.editorconfig`) or its extension (`.sh`, `.rs`): a
//! script starts with its shebang and `set -eu` and can run. The templates
//! of `~/.config/hzksh/templates/` add to the built-in ones or replace
//! them: `templates/Dockerfile` for files named so, `templates/sh` for
//! every `.sh`. A file that exists is never touched.

use std::io::Write;
use std::path::{Path, PathBuf};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const USAGE: &str = "usage: new FILE... | new --list";

/// The built-in templates, by the name or extension they are for.
const BUILT_IN: [(&str, &str); 11] = [
    ("sh", include_str!("../../assets/templates/sh")),
    ("bash", include_str!("../../assets/templates/bash")),
    ("py", include_str!("../../assets/templates/py")),
    ("rs", include_str!("../../assets/templates/rs")),
    ("go", include_str!("../../assets/templates/go")),
    ("html", include_str!("../../assets/templates/html")),
    ("htm", include_str!("../../assets/templates/html")),
    (
        "Dockerfile",
        include_str!("../../assets/templates/Dockerfile"),
    ),
    ("Makefile", include_str!("../../assets/templates/Makefile")),
    (
        ".editorconfig",
        include_str!("../../assets/templates/dot-editorconfig"),
    ),
    (
        ".gitignore",
        include_str!("../../assets/templates/dot-gitignore"),
    ),
];

/// The names a template is looked up by, most precise first: the whole
/// file name, then its extension.
pub fn keys(file: &Path) -> Vec<String> {
    let Some(name) = file.file_name().and_then(|name| name.to_str()) else {
        return Vec::new();
    };
    let mut keys = vec![name.to_owned()];
    if let Some((stem, extension)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !extension.is_empty()
    {
        keys.push(extension.to_owned());
    }
    keys
}

/// The template for `file`: the user's first, then the built-in one, with
/// the name of the template used.
pub fn template(file: &Path, own: Option<&Path>) -> Option<(String, String)> {
    for key in keys(file) {
        if let Some(text) = own.and_then(|dir| std::fs::read_to_string(dir.join(&key)).ok()) {
            return Some((key, text));
        }
        if let Some((_, text)) = BUILT_IN.iter().find(|(name, _)| *name == key) {
            return Some((key, (*text).to_owned()));
        }
    }
    None
}

/// `{{name}}` is the file's name without its extension.
pub fn fill(text: &str, file: &Path) -> String {
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| match name.rsplit_once('.') {
            Some((stem, _)) if !stem.is_empty() => stem,
            _ => name,
        })
        .unwrap_or_default();
    text.replace("{{name}}", name)
}

/// Writes `text` into a new `file`, executable when it starts with `#!`.
/// Never replaces one that exists: `Ok(false)` then.
pub fn create(file: &Path, text: &str) -> std::io::Result<bool> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = file.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let mode = match text.starts_with("#!") {
        true => 0o777,
        false => 0o666,
    };
    let opened = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(file);
    let mut handle = match opened {
        Ok(handle) => handle,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    handle.write_all(text.as_bytes())?;
    Ok(true)
}

fn own_dir(shell: &Shell) -> Option<PathBuf> {
    crate::config::config_dir(&|name| shell.var(name)).map(|dir| dir.join("templates"))
}

fn list(shell: &Shell, io: &mut StdIo) -> Result<i32, ShellError> {
    let mut names: Vec<(String, bool)> = BUILT_IN
        .iter()
        .map(|(name, _)| ((*name).to_owned(), false))
        .collect();
    if let Some(dir) = own_dir(shell)
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            names.retain(|(known, _)| *known != name);
            names.push((name, true));
        }
    }
    names.sort();
    let yours = crate::i18n::tr("yours");
    for (name, own) in names {
        let shown =
            match name.starts_with('.') || name.chars().next().is_some_and(char::is_uppercase) {
                true => name,
                false => format!("*.{name}"),
            };
        match own {
            true => writeln!(io.stdout, "{shown}  ({yours})"),
            false => writeln!(io.stdout, "{shown}"),
        }
        .map_err(io_error)?;
    }
    Ok(0)
}

pub fn new(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let files = &args[1..];
    if files.first().is_some_and(|arg| arg == "--list") {
        return list(shell, io);
    }
    if files.is_empty() || files.iter().any(|arg| arg.starts_with('-') && arg != "-") {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let own = own_dir(shell);
    let mut status = 0;
    for name in files {
        let file = shell.cwd.join(name);
        let found = template(&file, own.as_deref());
        let text = found
            .as_ref()
            .map(|(_, text)| fill(text, &file))
            .unwrap_or_default();
        match create(&file, &text) {
            Ok(true) => {}
            Ok(false) => {
                let line = crate::error::line(
                    &crate::i18n::tr(&format!("new: {name} already exists; it was left as it is")),
                    false,
                );
                io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                status = 1;
                continue;
            }
            Err(error) => {
                let line = crate::error::line(&format!("new: {name}: {error}"), false);
                io.stderr.write_all(line.as_bytes()).map_err(io_error)?;
                status = 1;
                continue;
            }
        }
        let said = match found {
            Some((key, _)) => {
                crate::i18n::tr(&format!("created {name} from the {key} template")).into_owned()
            }
            None => {
                crate::i18n::tr(&format!("created {name}, empty: no template for it")).into_owned()
            }
        };
        writeln!(io.stdout, "{said}").map_err(io_error)?;
    }
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_looked_up_by_its_name_then_its_extension() {
        assert_eq!(keys(Path::new("a/run.sh")), ["run.sh", "sh"]);
        assert_eq!(keys(Path::new("Dockerfile")), ["Dockerfile"]);
        assert_eq!(keys(Path::new(".editorconfig")), [".editorconfig"]);
        assert_eq!(template(Path::new("x.rs"), None).unwrap().0, "rs");
        assert_eq!(template(Path::new("notes.txt"), None), None);
        assert!(
            template(Path::new("index.html"), None)
                .unwrap()
                .1
                .contains("<title>{{name}}</title>")
        );
    }

    #[test]
    fn templates_of_your_own_come_first_and_add_new_kinds() {
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-new-{}", std::process::id())),
        );
        let own = dir.join("templates");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("sh"), "#!/bin/dash\n").unwrap();
        std::fs::write(own.join("txt"), "notes for {{name}}\n").unwrap();
        assert_eq!(
            template(Path::new("a.sh"), Some(&own)).unwrap().1,
            "#!/bin/dash\n"
        );
        let (key, text) = template(Path::new("todo.txt"), Some(&own)).unwrap();
        assert_eq!(key, "txt");
        assert_eq!(fill(&text, Path::new("todo.txt")), "notes for todo\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_script_can_run_and_nothing_is_overwritten() {
        use std::os::unix::fs::PermissionsExt;
        let dir = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-new-create-{}", std::process::id())),
        );
        let _ = std::fs::remove_dir_all(&dir);
        let script = dir.join("bin/run.sh");
        let (_, text) = template(&script, None).unwrap();
        assert_eq!(text, "#!/bin/sh\nset -eu\n\n");
        assert!(create(&script, &text).unwrap());
        let mode = std::fs::metadata(&script).unwrap().permissions().mode();
        assert_eq!(mode & 0o100, 0o100);
        assert!(!create(&script, "other").unwrap());
        assert_eq!(std::fs::read_to_string(&script).unwrap(), text);
        let page = dir.join("index.html");
        assert!(create(&page, "x").unwrap());
        assert_eq!(
            std::fs::metadata(&page).unwrap().permissions().mode() & 0o111,
            0
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
