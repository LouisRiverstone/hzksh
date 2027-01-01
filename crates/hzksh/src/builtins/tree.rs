//! `tree [-L N] [-a] [-d] [FOLDER]`: the folder drawn as a tree, folders
//! first. In a git repository only what git lists (so `.gitignore` is
//! followed); elsewhere everything but hidden folders. `-a` shows all but
//! `.git`. Links are shown, not followed, and another disk is not entered.
//! Options it does not know go to the system's `tree`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use hzksh_api::ui::{Colors, Role};

use super::dupes::on_screen;
use super::io_error;
use super::loc::git_files;
use crate::ShellError;
use crate::exec::jobs;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: tree [-L N] [-a] [-d] [FOLDER]";

/// Lines drawn at most, the folder's own not counted.
const MAX_LINES: usize = 2000;

#[derive(Debug, PartialEq, Eq, Default)]
struct Options {
    depth: Option<usize>,
    all: bool,
    dirs_only: bool,
    folder: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Own(Options),
    /// Something only the system's `tree` takes.
    External,
}

/// `None` on wrong usage.
fn parse(args: &[String]) -> Option<Parsed> {
    let mut options = Options::default();
    let mut args = args.iter();
    let mut no_more_options = false;
    while let Some(arg) = args.next() {
        match arg.strip_prefix('-').filter(|rest| !rest.is_empty()) {
            Some("-") if !no_more_options => no_more_options = true,
            Some("L") if !no_more_options => {
                let depth: usize = args.next()?.parse().ok()?;
                if depth == 0 {
                    return None;
                }
                options.depth = Some(depth);
            }
            Some(flags) if !no_more_options => {
                if !flags.chars().all(|flag| "ad".contains(flag)) {
                    return Some(Parsed::External);
                }
                options.all |= flags.contains('a');
                options.dirs_only |= flags.contains('d');
            }
            _ if options.folder.is_some() => return Some(Parsed::External),
            _ => options.folder = Some(arg.clone()),
        }
    }
    Some(Parsed::Own(options))
}

#[derive(Debug)]
enum Node {
    Dir(Folder),
    File { executable: bool },
    Link(PathBuf),
}

type Folder = BTreeMap<OsString, Node>;

fn node(path: &Path, meta: &std::fs::Metadata) -> Node {
    let kind = meta.file_type();
    if kind.is_dir() {
        Node::Dir(Folder::new())
    } else if kind.is_symlink() {
        Node::Link(std::fs::read_link(path).unwrap_or_default())
    } else {
        Node::File {
            executable: kind.is_file() && meta.permissions().mode() & 0o111 != 0,
        }
    }
}

/// Puts `found` at `path` (relative), creating the folders above it.
fn insert(root: &mut Folder, path: &Path, found: Node) {
    let mut names: Vec<OsString> = path
        .components()
        .filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_owned()),
            _ => None,
        })
        .collect();
    let Some(last) = names.pop() else {
        return;
    };
    let mut folder = root;
    for name in names {
        let entry = folder
            .entry(name)
            .or_insert_with(|| Node::Dir(Folder::new()));
        let Node::Dir(inner) = entry else {
            return;
        };
        folder = inner;
    }
    folder.entry(last).or_insert(found);
}

/// What git lists; a file removed and not yet committed is left out.
fn from_git(root: &Path, files: Vec<PathBuf>) -> Option<Folder> {
    let mut tree = Folder::new();
    for path in files {
        if jobs::interrupted() {
            return None;
        }
        if let (Ok(meta), Ok(relative)) =
            (std::fs::symlink_metadata(&path), path.strip_prefix(root))
        {
            insert(&mut tree, relative, node(&path, &meta));
        }
    }
    Some(tree)
}

/// Reads the disk down to `depth` levels. `None` when interrupted.
fn walk(root: &Path, all: bool, depth: Option<usize>) -> Option<Folder> {
    let device = std::fs::metadata(root).map(|meta| meta.dev()).ok();
    let mut tree = Folder::new();
    let mut folders = vec![(PathBuf::new(), 1)];
    while let Some((relative, level)) = folders.pop() {
        if jobs::interrupted() {
            return None;
        }
        let Ok(entries) = std::fs::read_dir(root.join(&relative)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            // `DirEntry::metadata` does not follow links.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let hidden_folder = meta.is_dir() && name.as_bytes().starts_with(b".");
            if name == ".git" || (!all && hidden_folder) {
                continue;
            }
            let path = relative.join(&name);
            let inside = meta.is_dir() && Some(meta.dev()) == device;
            insert(&mut tree, &path, node(&entry.path(), &meta));
            if inside && depth.is_none_or(|depth| level < depth) {
                folders.push((path, level + 1));
            }
        }
    }
    Some(tree)
}

/// The tree below `root` and whether git chose what is in it. `None` when
/// interrupted.
fn collect(root: &Path, options: &Options) -> Option<(Folder, bool)> {
    // Nothing listed is also a folder git ignores, asked for by name.
    let listed = match options.all {
        true => None,
        false => git_files(root).filter(|files| !files.is_empty()),
    };
    match listed {
        Some(files) => from_git(root, files).map(|tree| (tree, true)),
        None => walk(root, options.all, options.depth).map(|tree| (tree, false)),
    }
}

struct Look {
    colors: Colors,
    ascii: bool,
    /// Drawn before each folder; empty for none.
    icon: String,
    depth: Option<usize>,
    dirs_only: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    folders: usize,
    files: usize,
    lines: usize,
    /// Lines over the limit, not drawn.
    more: usize,
}

fn draw(
    folder: &Folder,
    prefix: &str,
    level: usize,
    look: &Look,
    out: &mut Vec<u8>,
    counts: &mut Counts,
) {
    let mut entries: Vec<(&OsString, &Node)> = folder
        .iter()
        .filter(|(_, node)| !look.dirs_only || matches!(node, Node::Dir(_)))
        .collect();
    entries.sort_by_cached_key(|(name, node)| {
        let lower = name.to_string_lossy().to_lowercase();
        (!matches!(node, Node::Dir(_)), lower, (*name).clone())
    });
    let (branch, last, bar) = match look.ascii {
        true => ("|-- ", "`-- ", "|   "),
        false => ("├── ", "└── ", "│   "),
    };
    let colors = &look.colors;
    for (at, (name, node)) in entries.iter().enumerate() {
        let is_last = at + 1 == entries.len();
        match node {
            Node::Dir(_) => counts.folders += 1,
            _ => counts.files += 1,
        }
        if counts.lines < MAX_LINES {
            counts.lines += 1;
            let shown = on_screen(Path::new(name));
            let shown = match node {
                Node::Dir(_) => {
                    let name = colors.paint(Role::Accent, &format!("{shown}/"));
                    format!("{}{name}", look.icon)
                }
                Node::File { executable: true } => colors.paint(Role::Ok, &shown),
                Node::File { .. } => shown,
                Node::Link(target) => {
                    let to = format!("→ {}", on_screen(target));
                    format!("{shown} {}", colors.paint(Role::Muted, &to))
                }
            };
            let joint = colors.paint(Role::Muted, if is_last { last } else { branch });
            let line = format!("{}{joint}{shown}\n", colors.paint(Role::Muted, prefix));
            out.extend_from_slice(line.as_bytes());
        } else {
            counts.more += 1;
        }
        let Node::Dir(inner) = node else {
            continue;
        };
        if look.depth.is_none_or(|depth| level < depth) {
            let prefix = format!("{prefix}{}", if is_last { "    " } else { bar });
            draw(inner, &prefix, level + 1, look, out, counts);
        }
    }
}

/// The folder as `title` and what is below it.
fn render(tree: &Folder, title: &str, look: &Look) -> (Vec<u8>, Counts) {
    let mut out = format!("{}\n", look.colors.paint(Role::Accent, title)).into_bytes();
    let mut counts = Counts::default();
    draw(tree, "", 1, look, &mut out, &mut counts);
    (out, counts)
}

/// `3 folders, 12 files`, translated.
fn summary(counts: &Counts, dirs_only: bool, git: bool) -> String {
    let part = |count: usize, one: &str, many: &str| match count {
        1 => tr(one).into_owned(),
        _ => tr(&format!("{count} {many}")).into_owned(),
    };
    let mut text = part(counts.folders, "1 folder", "folders");
    if !dirs_only {
        text.push_str(", ");
        text.push_str(&part(counts.files, "1 file", "files"));
    }
    if git {
        text.push_str(" · ");
        text.push_str(&tr(".gitignore followed"));
    }
    text
}

/// The system's `tree`, for what this one does not take.
fn external(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let path = shell.var("PATH").unwrap_or_default();
    let Some(program) = crate::exec::path_hash::search_all("tree", &path)
        .into_iter()
        .next()
    else {
        writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
        return Ok(2);
    };
    let mut line = super::quote(&program.to_string_lossy());
    for arg in &args[1..] {
        line.push(' ');
        line.push_str(&super::quote(arg));
    }
    let aliases = &shell.aliases;
    let program = crate::parse::parse(&line, &|name: &str| aliases.get(name).cloned())?;
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_program(shell, &program, &io.streams))
}

pub fn tree(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let options = match parse(&args[1..]) {
        Some(Parsed::Own(options)) => options,
        Some(Parsed::External) => return external(shell, args, io),
        None => {
            writeln!(io.stderr, "{}", tr(USAGE)).map_err(io_error)?;
            return Ok(2);
        }
    };
    let given = options.folder.as_deref().unwrap_or(".");
    let root = shell.cwd.join(crate::bytes::path(given));
    if given.is_empty() || !root.is_dir() {
        let why = format!("tree: {given} is not a folder");
        writeln!(io.stderr, "{}", tr(&why)).map_err(io_error)?;
        return Ok(2);
    }
    if let Err(error) = std::fs::read_dir(&root) {
        writeln!(io.stderr, "tree: {given}: {error}").map_err(io_error)?;
        return Ok(2);
    }
    let Some((tree, git)) = collect(&root, &options) else {
        return Ok(jobs::STATUS_INTERRUPTED);
    };
    let color = io.tty() && crate::error::no_color_unset();
    let look = Look {
        colors: Colors::new(&*shell, color),
        ascii: crate::theme::current_icons().mode == crate::theme::IconMode::Ascii,
        icon: match color {
            true => crate::theme::icon_prefix(hzksh_api::icons::FOLDER),
            false => String::new(),
        },
        depth: options.depth,
        dirs_only: options.dirs_only,
    };
    let title = on_screen(&crate::bytes::path(given));
    let (mut out, counts) = render(&tree, &title, &look);
    if color {
        let text = summary(&counts, options.dirs_only, git);
        let text = format!("\n{}\n", look.colors.paint(Role::Muted, &text));
        out.extend_from_slice(text.as_bytes());
    }
    match io.stdout.write_all(&out).and_then(|()| io.stdout.flush()) {
        Ok(()) => {}
        // The reader went away (`| head`): done.
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => return Ok(0),
        Err(error) => return Err(io_error(error)),
    }
    if counts.more > 0 {
        let count = counts.more;
        let warning = format!("… {count} more (tree -L N or a subfolder)");
        writeln!(io.stderr, "{}", tr(&warning)).map_err(io_error)?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: PathBuf) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "").unwrap();
    }

    fn drawn(root: &Path, options: Options) -> (String, Counts) {
        let (tree, _) = collect(root, &options).unwrap();
        let look = Look {
            colors: Colors::default(),
            ascii: false,
            icon: String::new(),
            depth: options.depth,
            dirs_only: options.dirs_only,
        };
        let (out, counts) = render(&tree, ".", &look);
        (String::from_utf8(out).unwrap(), counts)
    }

    #[test]
    fn folders_first_depth_dirs_only_hidden_and_links() {
        let dir = crate::fsx::private_temp_dir("tree").unwrap();
        write(dir.join("b.txt"));
        write(dir.join("A.txt"));
        write(dir.join("src/deep/x"));
        write(dir.join(".hidden/y"));
        std::os::unix::fs::symlink("src", dir.join("link")).unwrap();
        let (out, counts) = drawn(&dir, Options::default());
        assert_eq!(
            out,
            ".\n├── src/\n│   └── deep/\n│       └── x\n├── A.txt\n├── b.txt\n└── link → src\n"
        );
        assert_eq!((counts.folders, counts.files), (2, 4));
        let one = Options {
            depth: Some(1),
            ..Options::default()
        };
        assert_eq!(
            drawn(&dir, one).0,
            ".\n├── src/\n├── A.txt\n├── b.txt\n└── link → src\n"
        );
        let folders = Options {
            dirs_only: true,
            ..Options::default()
        };
        assert_eq!(drawn(&dir, folders).0, ".\n└── src/\n    └── deep/\n");
        let all = Options {
            all: true,
            ..Options::default()
        };
        assert!(drawn(&dir, all).0.contains("├── .hidden/\n│   └── y\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ascii_connectors_colors_and_the_line_limit() {
        let mut tree = Folder::new();
        for at in 0..MAX_LINES + 5 {
            insert(
                &mut tree,
                Path::new(&format!("f{at:05}")),
                Node::File {
                    executable: at == 0,
                },
            );
        }
        let colors = Colors::fallback();
        let look = Look {
            colors: colors.clone(),
            ascii: true,
            icon: String::new(),
            depth: None,
            dirs_only: false,
        };
        let (out, counts) = render(&tree, "p", &look);
        let out = String::from_utf8(out).unwrap();
        assert_eq!((counts.lines, counts.more), (MAX_LINES, 5));
        assert_eq!(out.lines().count(), MAX_LINES + 1);
        assert!(out.contains(&colors.paint(Role::Muted, "|-- ")), "{out}");
        assert!(out.contains(&colors.paint(Role::Ok, "f00000")));
    }

    #[test]
    fn a_repository_follows_gitignore() {
        let dir = crate::fsx::private_temp_dir("tree-git").unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&dir)
            .env("HOME", &*dir)
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::write(dir.join(".gitignore"), "build/\n").unwrap();
        write(dir.join("build/out"));
        write(dir.join("src/new.rs"));
        let (out, _) = drawn(&dir, Options::default());
        assert_eq!(out, ".\n├── src/\n│   └── new.rs\n└── .gitignore\n");
        let ignored = drawn(&dir.join("build"), Options::default()).0;
        assert_eq!(ignored, ".\n└── out\n");
        let all = Options {
            all: true,
            ..Options::default()
        };
        let out = drawn(&dir, all).0;
        assert!(out.contains("build/") && !out.contains(".git/"), "{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_options_the_system_ones_and_wrong_usage() {
        let parsed =
            |words: &[&str]| parse(&words.iter().map(|w| w.to_string()).collect::<Vec<_>>());
        assert_eq!(
            parsed(&["-ad", "-L", "2", "src"]),
            Some(Parsed::Own(Options {
                depth: Some(2),
                all: true,
                dirs_only: true,
                folder: Some("src".into()),
            }))
        );
        assert_eq!(
            parsed(&["--", "-x"]),
            Some(Parsed::Own(Options {
                folder: Some("-x".into()),
                ..Options::default()
            }))
        );
        for external in [&["-J"][..], &["--bogus"], &["a", "b"], &["-I", "x"]] {
            assert_eq!(parsed(external), Some(Parsed::External), "{external:?}");
        }
        for bad in [&["-L"][..], &["-L", "0"], &["-L", "x"]] {
            assert_eq!(parsed(bad), None, "{bad:?}");
        }
    }
}
