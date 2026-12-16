//! Language prompt segments: `node`, `ts`, `bun`, `rust`, `go`, `php`,
//! `python`, `java`, `dotnet`, `ruby`, `lua`, `perl`, `scala`, `haskell`,
//! `flutter`, `laravel`, `package`.
//!
//! Each one shows only inside a matching project. Versions come from files
//! when possible (nvm install path, `node_modules/typescript`, toolchain
//! files); otherwise the tool runs once and the answer is cached until the
//! binary changes.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod langs;
pub mod managers;
mod tools;

use std::path::{Path, PathBuf};

use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};
use langs::{
    dotnet_version, flutter_version, haskell_version, java_version, laravel_version, lua_version,
    package_text, perl_version, ruby_version, scala_version,
};
pub use langs::{release_version, sbt_scala_version};
use managers::{GOENV, Manager, NODENV, PHPENV};
use tools::{first_version, package_version, run_version};

/// A language segment as data: when it applies and how to read the version.
struct Lang {
    name: &'static str,
    icon: &'static str,
    color: u8,
    /// Files whose presence in the cwd or a parent marks a project.
    markers: &'static [&'static str],
    /// File extensions in the cwd that also mark a project.
    extensions: &'static [&'static str],
    version: fn(&PromptCtx<'_>) -> Option<String>,
}

impl Segment for Lang {
    fn name(&self) -> &'static str {
        self.name
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        self.markers.iter().any(|m| ctx.dir.find_up(m).is_some())
            || self.extensions.iter().any(|e| ctx.dir.has_ext_in_cwd(e))
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let version = (self.version)(ctx);
        Ok(version.map(|v| SegmentOut::new(v, self.color).icon(self.icon)))
    }
}

/// Registers one [`Lang`] as its own plugin, so each can be turned off.
pub struct LangPlugin {
    lang: fn() -> Lang,
    name: &'static str,
}

impl Plugin for LangPlugin {
    fn name(&self) -> &'static str {
        self.name
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.segment((self.lang)());
        Ok(())
    }
}

fn binary(ctx: &PromptCtx<'_>, name: &str) -> Option<PathBuf> {
    hzksh_api::find_program(&(ctx.env)("PATH")?, name)
}

/// Version of the `name` on `$PATH`: the one its version manager pins when
/// it is a shim, else what `name args` prints (cached per binary).
fn managed_version(
    ctx: &PromptCtx<'_>,
    name: &str,
    manager: Option<&Manager>,
    asdf_tool: &str,
    args: &[&str],
) -> Option<String> {
    let path = binary(ctx, name)?;
    if let Some(pin) = managers::pinned(ctx, &path, manager, asdf_tool) {
        return Some(pin);
    }
    ctx.versions
        .get_or_compute(name, &path, &|| first_version(&run_version(&path, args)?))
}

/// `~/.nvm/versions/node/v22.1.0/bin/node` → `22.1.0`.
pub fn nvm_version(node: &Path) -> Option<String> {
    let dir = node.parent()?.parent()?;
    let is_nvm = dir.parent()?.ends_with("versions/node");
    let name = dir.file_name()?.to_string_lossy();
    is_nvm.then(|| name.trim_start_matches('v').to_owned())
}

fn node_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let node = binary(ctx, "node")?;
    if let Some(version) = nvm_version(&node) {
        return Some(version);
    }
    managed_version(ctx, "node", Some(&NODENV), "nodejs", &["--version"])
}

fn ts_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let project = ctx.dir.find_up("tsconfig.json")?;
    package_version(&project.join("node_modules/typescript/package.json"))
}

fn bun_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let bun = binary(ctx, "bun")?;
    ctx.versions
        .get_or_compute("bun", &bun, &|| run_version(&bun, &["--version"]))
}

/// The `rustc` of the toolchain that applies here: `RUSTUP_TOOLCHAIN`, a
/// `rust-toolchain(.toml)` file, then rustup's default. The proxy in
/// `~/.cargo/bin` never changes, so the real binary is the cache key.
pub fn toolchain_rustc(
    rustup_home: &Path,
    project: Option<&Path>,
    env_toolchain: Option<String>,
) -> Option<PathBuf> {
    let from_file = project.and_then(|dir| {
        let text = std::fs::read_to_string(dir.join("rust-toolchain.toml"))
            .or_else(|_| std::fs::read_to_string(dir.join("rust-toolchain")))
            .ok()?;
        toolchain_channel(&text)
    });
    let from_settings = || {
        let text = std::fs::read_to_string(rustup_home.join("settings.toml")).ok()?;
        text.lines()
            .find_map(|line| line.strip_prefix("default_toolchain"))
            .map(|rest| {
                rest.trim_start_matches([' ', '='])
                    .trim()
                    .trim_matches('"')
                    .to_owned()
            })
    };
    let wanted = env_toolchain.or(from_file).or_else(from_settings)?;
    let toolchains = std::fs::read_dir(rustup_home.join("toolchains")).ok()?;
    let dir = toolchains.flatten().map(|e| e.path()).find(|path| {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        name == wanted || name.starts_with(&format!("{wanted}-"))
    })?;
    Some(dir.join("bin/rustc"))
}

/// Channel of a `rust-toolchain` file, plain or TOML (`channel = "1.80"`).
pub fn toolchain_channel(text: &str) -> Option<String> {
    let text = text.trim();
    if !text.contains('=') {
        return text
            .lines()
            .next()
            .map(str::to_owned)
            .filter(|l| !l.is_empty());
    }
    text.lines()
        .find_map(|line| line.trim().strip_prefix("channel"))
        .map(|rest| {
            rest.trim_start_matches([' ', '='])
                .trim()
                .trim_matches('"')
                .to_owned()
        })
}

fn rust_version(ctx: &PromptCtx<'_>) -> Option<String> {
    let env = ctx.env;
    let rustup_home = env("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".rustup")));
    let project = ctx.dir.find_up("Cargo.toml");
    let rustc = rustup_home
        .and_then(|home| toolchain_rustc(&home, project, env("RUSTUP_TOOLCHAIN")))
        .filter(|path| path.exists())
        .or_else(|| binary(ctx, "rustc"))?;
    ctx.versions.get_or_compute("rust", &rustc, &|| {
        run_version(&rustc, &["--version"]).and_then(|out| first_version(&out))
    })
}

fn go_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "go", Some(&GOENV), "golang", &["version"])
}

fn php_version(ctx: &PromptCtx<'_>) -> Option<String> {
    managed_version(ctx, "php", Some(&PHPENV), "php", &["-v"])
}

macro_rules! lang_plugin {
    ($fn_name:ident, $name:literal, $icon:literal, $color:literal, [$($marker:literal),*], [$($ext:literal),*], $version:path) => {
        pub fn $fn_name() -> LangPlugin {
            fn lang() -> Lang {
                Lang {
                    name: $name,
                    icon: $icon,
                    color: $color,
                    markers: &[$($marker),*],
                    extensions: &[$($ext),*],
                    version: $version,
                }
            }
            LangPlugin { lang, name: $name }
        }
    };
}

lang_plugin!(
    node,
    "node",
    "\u{e718}",
    70,
    ["package.json", ".nvmrc", ".node-version"],
    [],
    node_version
);
lang_plugin!(ts, "ts", "\u{e628}", 32, ["tsconfig.json"], [], ts_version);
lang_plugin!(
    bun,
    "bun",
    "bun",
    180,
    ["bun.lock", "bun.lockb", "bunfig.toml"],
    [],
    bun_version
);
lang_plugin!(
    rust,
    "rust",
    "\u{e7a8}",
    37,
    ["Cargo.toml", "rust-toolchain", "rust-toolchain.toml"],
    ["rs"],
    rust_version
);
lang_plugin!(
    go,
    "go",
    "\u{e627}",
    37,
    ["go.mod", "go.work"],
    ["go"],
    go_version
);
lang_plugin!(
    php,
    "php",
    "\u{e608}",
    99,
    ["composer.json"],
    ["php"],
    php_version
);

lang_plugin!(
    java,
    "java",
    "\u{e738}",
    32,
    [
        "pom.xml",
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
        ".java-version"
    ],
    ["java"],
    java_version
);
lang_plugin!(
    dotnet,
    "dotnet",
    "\u{e77f}",
    134,
    ["global.json", "Directory.Build.props"],
    ["csproj", "fsproj", "vbproj", "sln", "slnx"],
    dotnet_version
);
lang_plugin!(
    ruby,
    "ruby",
    "\u{e791}",
    168,
    ["Gemfile", "Rakefile", ".ruby-version"],
    ["rb"],
    ruby_version
);
lang_plugin!(
    lua,
    "lua",
    "\u{e620}",
    32,
    [".lua-version"],
    ["lua", "rockspec"],
    lua_version
);
lang_plugin!(
    perl,
    "perl",
    "\u{e769}",
    67,
    ["cpanfile", "Makefile.PL", "Build.PL", ".perl-version"],
    ["pl", "pm"],
    perl_version
);
lang_plugin!(
    scala,
    "scala",
    "\u{e737}",
    160,
    ["build.sbt", ".scala-version"],
    ["scala", "sc"],
    scala_version
);
lang_plugin!(
    haskell,
    "haskell",
    "\u{e777}",
    172,
    ["stack.yaml", "cabal.project"],
    ["cabal", "hs"],
    haskell_version
);
lang_plugin!(
    flutter,
    "flutter",
    "\u{e798}",
    38,
    [".fvmrc", ".fvm"],
    [],
    flutter_version
);
lang_plugin!(
    laravel,
    "laravel",
    "\u{e73f}",
    161,
    ["artisan"],
    [],
    laravel_version
);
lang_plugin!(
    package,
    "package",
    "\u{f487}",
    117,
    ["package.json"],
    [],
    package_text
);

/// Files that mark a Python project.
const PYTHON_MARKERS: [&str; 6] = [
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "setup.cfg",
    "Pipfile",
    "tox.ini",
];

/// Virtualenv names that say nothing: the project directory is shown.
const GENERIC_VENV_NAMES: [&str; 4] = ["virtualenv", "venv", ".venv", "env"];

/// `python`: the active virtualenv or conda env, else the pyenv version,
/// else the `python3` version inside a Python project.
pub struct Python;

/// Name shown for a virtualenv: `~/proj/.venv` → `proj`.
pub fn venv_name(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if !GENERIC_VENV_NAMES.contains(&name.as_str()) {
        return Some(name);
    }
    path.parent()
        .and_then(Path::file_name)
        .map(|parent| parent.to_string_lossy().into_owned())
        .or(Some(name))
}

fn set(ctx: &PromptCtx<'_>, name: &str) -> Option<String> {
    (ctx.env)(name).filter(|value| !value.is_empty())
}

impl Segment for Python {
    fn name(&self) -> &'static str {
        "python"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ["VIRTUAL_ENV", "CONDA_DEFAULT_ENV", "PYENV_VERSION"]
            .iter()
            .any(|name| set(ctx, name).is_some())
            || ctx.dir.find_up(".python-version").is_some()
            || PYTHON_MARKERS.iter().any(|m| ctx.dir.find_up(m).is_some())
            || ctx.dir.has_ext_in_cwd("py")
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let text = set(ctx, "VIRTUAL_ENV")
            .and_then(|venv| venv_name(Path::new(&venv)))
            .or_else(|| set(ctx, "CONDA_DEFAULT_ENV"))
            .or_else(|| set(ctx, "PYENV_VERSION"))
            .or_else(|| {
                let dir = ctx.dir.find_up(".python-version")?;
                let text = std::fs::read_to_string(dir.join(".python-version")).ok()?;
                text.lines().next().map(|line| line.trim().to_owned())
            })
            .or_else(|| {
                let python = binary(ctx, "python3")?;
                ctx.versions.get_or_compute("python", &python, &|| {
                    first_version(&run_version(&python, &["--version"])?)
                })
            });
        Ok(text
            .filter(|t| !t.is_empty())
            .map(|t| SegmentOut::new(t, 37).icon("\u{e73c}")))
    }
}

/// `python` as a plugin of its own, like the other languages.
pub struct PythonPlugin;

impl Plugin for PythonPlugin {
    fn name(&self) -> &'static str {
        "python"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.segment(Python);
        Ok(())
    }
}

/// Every language plugin of this crate.
pub fn all() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(PythonPlugin),
        Box::new(node()),
        Box::new(ts()),
        Box::new(bun()),
        Box::new(rust()),
        Box::new(go()),
        Box::new(php()),
        Box::new(java()),
        Box::new(dotnet()),
        Box::new(ruby()),
        Box::new(lua()),
        Box::new(perl()),
        Box::new(scala()),
        Box::new(haskell()),
        Box::new(flutter()),
        Box::new(laravel()),
        Box::new(package()),
    ]
}

#[cfg(test)]
mod tests;
