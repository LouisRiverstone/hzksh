//! Directory listing of the cwd and its parents for [`DirCtx`], cached by
//! directory mtime so unchanged directories are never listed twice.

use crate::theme::Paint;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use hzksh_api::DirCtx;

/// Directories whose listing is kept; past it, only the current path's
/// levels stay, so a long session through many directories stays small.
const MAX_CACHED_DIRS: usize = 128;

#[derive(Debug, Default)]
pub struct DirIndex {
    cache: HashMap<PathBuf, (SystemTime, HashSet<OsString>)>,
}

impl DirIndex {
    fn entries(&mut self, dir: &Path) -> HashSet<OsString> {
        let modified = dir.metadata().and_then(|m| m.modified()).ok();
        if let (Some(modified), Some((cached_at, names))) = (modified, self.cache.get(dir))
            && *cached_at == modified
        {
            return names.clone();
        }
        let names: HashSet<OsString> = std::fs::read_dir(dir)
            .map(|entries| entries.flatten().map(|e| e.file_name()).collect())
            .unwrap_or_default();
        if let Some(modified) = modified {
            self.cache.insert(dir.to_owned(), (modified, names.clone()));
        }
        names
    }

    /// Levels from `cwd` up to `home` (inclusive) when inside it, else to `/`.
    pub fn build(&mut self, cwd: &Path, home: Option<&Path>) -> DirCtx {
        let mut levels = Vec::new();
        for dir in cwd.ancestors() {
            levels.push((dir.to_owned(), self.entries(dir)));
            if Some(dir) == home {
                break;
            }
        }
        if self.cache.len() > MAX_CACHED_DIRS {
            self.cache
                .retain(|dir, _| levels.iter().any(|(level, _)| level == dir));
        }
        DirCtx { levels }
    }
}

/// Lean `dir` segment text: `~` for home, parents dimmed and shortened to
/// one letter when the path is too long, last component bold.
pub fn render_dir(cwd: &Path, home: Option<&Path>, max_width: usize, colors: &DirColors) -> String {
    // Bytes that are not UTF-8 show as `\xHH`, not as a replacement mark,
    // and control characters as escapes: a name must not drive the terminal.
    let shown = |path: &Path| {
        let mut out = String::new();
        for c in crate::bytes::visible(&crate::bytes::from_os(path.as_os_str())).chars() {
            match c.is_control() {
                true => out.extend(c.escape_default()),
                false => out.push(c),
            }
        }
        out
    };
    // An empty HOME or `/` is no home: nothing is `~` under it.
    let home = home.filter(|h| !h.as_os_str().is_empty() && *h != Path::new("/"));
    let (prefix, rest) = match home.and_then(|h| cwd.strip_prefix(h).ok()) {
        Some(rest) => ("~".to_owned(), shown(rest)),
        None => (String::new(), shown(cwd).trim_start_matches('/').to_owned()),
    };
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    let Some((last, parents)) = parts.split_last() else {
        let shown = if prefix.is_empty() { "/" } else { &prefix };
        return format!("\x1b[1;{}m{shown}\x1b[0m", colors.anchor.sgr());
    };
    let full_len = prefix.chars().count() + rest.chars().count() + 1;
    let shorten = full_len > max_width;
    let mut out = String::new();
    let lead = if prefix.is_empty() {
        "/".to_owned()
    } else {
        format!("{prefix}/")
    };
    out.push_str(&format!("\x1b[{}m{lead}", colors.normal.sgr()));
    for parent in parents {
        match shorten {
            true => {
                let short: String = parent.chars().take(1).collect();
                out.push_str(&format!(
                    "\x1b[{}m{short}\x1b[{}m/",
                    colors.short.sgr(),
                    colors.normal.sgr()
                ));
            }
            false => out.push_str(&format!("{parent}/")),
        }
    }
    out.push_str(&format!("\x1b[1;{}m{last}\x1b[0m", colors.anchor.sgr()));
    out
}

#[derive(Debug, Clone, Copy)]
pub struct DirColors {
    pub normal: Paint,
    pub anchor: Paint,
    pub short: Paint,
}

#[cfg(test)]
mod tests {
    use super::*;

    const COLORS: DirColors = DirColors {
        normal: Paint::Fixed(31),
        anchor: Paint::Fixed(39),
        short: Paint::Fixed(103),
    };

    fn plain(text: &str) -> String {
        let mut out = String::new();
        let mut in_escape = false;
        for c in text.chars() {
            match (in_escape, c) {
                (false, '\x1b') => in_escape = true,
                (true, 'm') => in_escape = false,
                (true, _) => {}
                (false, c) => out.push(c),
            }
        }
        out
    }

    #[test]
    fn home_and_root() {
        let home = Path::new("/home/u");
        assert_eq!(
            plain(&render_dir(Path::new("/home/u"), Some(home), 80, &COLORS)),
            "~"
        );
        assert_eq!(
            plain(&render_dir(Path::new("/"), Some(home), 80, &COLORS)),
            "/"
        );
        assert_eq!(
            plain(&render_dir(
                Path::new("/home/u/src/app"),
                Some(home),
                80,
                &COLORS
            )),
            "~/src/app"
        );
        assert_eq!(
            plain(&render_dir(Path::new("/etc/ssh"), Some(home), 80, &COLORS)),
            "/etc/ssh"
        );
    }

    #[test]
    fn long_paths_shorten_parents() {
        let home = Path::new("/home/u");
        let cwd = Path::new("/home/u/projects/company/service/crates/core");
        assert_eq!(
            plain(&render_dir(cwd, Some(home), 20, &COLORS)),
            "~/p/c/s/c/core"
        );
    }

    #[test]
    fn the_index_forgets_old_directories() {
        let base = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-dirs-{}", std::process::id())),
        );
        let mut index = DirIndex::default();
        for n in 0..MAX_CACHED_DIRS + 10 {
            let dir = base.join(n.to_string());
            std::fs::create_dir_all(&dir).unwrap();
            index.build(&dir, Some(&base));
            assert!(
                index.cache.len() <= MAX_CACHED_DIRS + 2,
                "{}",
                index.cache.len()
            );
        }
        let last = base.join((MAX_CACHED_DIRS + 9).to_string());
        assert!(index.cache.contains_key(&last));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn index_stops_at_home_and_sees_files() {
        let base = hzksh_testdir::TempDir::at(
            std::env::temp_dir().join(format!("hzksh-dir-{}", std::process::id())),
        );
        let inner = base.join("project/src");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(base.join("project/Cargo.toml"), "").unwrap();
        let mut index = DirIndex::default();
        let ctx = index.build(&inner, Some(&base));
        assert_eq!(ctx.levels.len(), 3);
        assert_eq!(
            ctx.find_up("Cargo.toml"),
            Some(base.join("project").as_path())
        );
        std::fs::write(inner.join("new.rs"), "").unwrap();
        let ctx = index.build(&inner, Some(&base));
        assert!(ctx.has_ext_in_cwd("rs"));
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn control_characters_are_shown_not_sent() {
        let cwd = Path::new("/tmp/x\x1b]0;pwned\x07\n\u{9b}/y");
        let shown = plain(&render_dir(cwd, None, 200, &COLORS));
        assert_eq!(shown, r"/tmp/x\u{1b}]0;pwned\u{7}\n\u{9b}/y");
    }

    #[test]
    fn an_empty_or_root_home_is_no_home() {
        for home in ["", "/"] {
            assert_eq!(
                plain(&render_dir(
                    Path::new("/etc/ssh"),
                    Some(Path::new(home)),
                    80,
                    &COLORS
                )),
                "/etc/ssh"
            );
        }
    }
}
