//! Version managers that put a shim on `$PATH` (rbenv, nodenv, asdf...).
//! A shim never changes, so its output cannot be cached by binary: the
//! version is read from what the manager would pick, without running it.

use std::path::{Path, PathBuf};

use hzksh_api::PromptCtx;

/// A manager in the rbenv family: `<root>/shims/<tool>`, a version env var,
/// a per-project file, and `<root>/version` as the global default.
pub struct Manager {
    pub root_env: &'static str,
    /// Under `$HOME` when `root_env` is unset.
    pub root_dir: &'static str,
    pub version_env: &'static str,
    pub file: &'static str,
}

pub const NODENV: Manager = Manager {
    root_env: "NODENV_ROOT",
    root_dir: ".nodenv",
    version_env: "NODENV_VERSION",
    file: ".node-version",
};
pub const GOENV: Manager = Manager {
    root_env: "GOENV_ROOT",
    root_dir: ".goenv",
    version_env: "GOENV_VERSION",
    file: ".go-version",
};
pub const PHPENV: Manager = Manager {
    root_env: "PHPENV_ROOT",
    root_dir: ".phpenv",
    version_env: "PHPENV_VERSION",
    file: ".php-version",
};
pub const JENV: Manager = Manager {
    root_env: "JENV_ROOT",
    root_dir: ".jenv",
    version_env: "JENV_VERSION",
    file: ".java-version",
};
pub const RBENV: Manager = Manager {
    root_env: "RBENV_ROOT",
    root_dir: ".rbenv",
    version_env: "RBENV_VERSION",
    file: ".ruby-version",
};
pub const LUAENV: Manager = Manager {
    root_env: "LUAENV_ROOT",
    root_dir: ".luaenv",
    version_env: "LUAENV_VERSION",
    file: ".lua-version",
};
pub const PLENV: Manager = Manager {
    root_env: "PLENV_ROOT",
    root_dir: ".plenv",
    version_env: "PLENV_VERSION",
    file: ".perl-version",
};
pub const SCALAENV: Manager = Manager {
    root_env: "SCALAENV_ROOT",
    root_dir: ".scalaenv",
    version_env: "SCALAENV_VERSION",
    file: ".scala-version",
};

fn env(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

fn root(ctx: &PromptCtx<'_>, root_env: &str, root_dir: &str) -> Option<PathBuf> {
    env(ctx, root_env)
        .map(PathBuf::from)
        .or_else(|| env(ctx, "HOME").map(|home| Path::new(&home).join(root_dir)))
}

/// First word of the first line that is not blank or a comment.
pub fn first_word(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .and_then(|line| line.split_whitespace().next())
        .map(str::to_owned)
}

fn rbenv_like(ctx: &PromptCtx<'_>, binary: &Path, manager: &Manager) -> Option<String> {
    let root = root(ctx, manager.root_env, manager.root_dir)?;
    if !binary.starts_with(root.join("shims")) {
        return None;
    }
    env(ctx, manager.version_env)
        .or_else(|| first_word(&ctx.dir.find_up(manager.file)?.join(manager.file)))
        .or_else(|| first_word(&root.join("version")))
}

/// `tool version` in a `.tool-versions` file.
pub fn tool_versions_entry(text: &str, tool: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        (words.next() == Some(tool)).then(|| words.next().map(str::to_owned))?
    })
}

fn asdf(ctx: &PromptCtx<'_>, binary: &Path, tool: &str) -> Option<String> {
    let root = root(ctx, "ASDF_DATA_DIR", ".asdf")?;
    if !binary.starts_with(root.join("shims")) {
        return None;
    }
    let env_name = format!("ASDF_{}_VERSION", tool.to_uppercase().replace('-', "_"));
    let from_file = |dir: &Path| {
        let text = std::fs::read_to_string(dir.join(".tool-versions")).ok()?;
        tool_versions_entry(&text, tool)
    };
    env(ctx, &env_name)
        .or_else(|| {
            ctx.dir
                .levels
                .iter()
                .filter(|(_, names)| names.contains(std::ffi::OsStr::new(".tool-versions")))
                .find_map(|(dir, _)| from_file(dir))
        })
        .or_else(|| from_file(Path::new(&env(ctx, "HOME")?)))
}

/// Version picked by the manager whose shim `binary` is, if any.
pub fn pinned(
    ctx: &PromptCtx<'_>,
    binary: &Path,
    manager: Option<&Manager>,
    asdf_tool: &str,
) -> Option<String> {
    manager
        .and_then(|manager| rbenv_like(ctx, binary, manager))
        .or_else(|| asdf(ctx, binary, asdf_tool))
}

/// Version in an install path: `~/.rvm/rubies/ruby-3.3.0/bin/ruby` with
/// `("rubies", "ruby-")` is `3.3.0`.
pub fn install_dir_version(binary: &Path, parent: &str, prefix: &str) -> Option<String> {
    let dir = binary.parent()?.parent()?;
    if !dir.parent()?.ends_with(parent) {
        return None;
    }
    let name = dir.file_name()?.to_string_lossy();
    Some(name.strip_prefix(prefix).unwrap_or(&name).to_owned())
}
