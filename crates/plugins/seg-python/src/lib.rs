//! `python` prompt segment: the active virtualenv or conda env, else the
//! pyenv version, else the `python3` version inside a Python project.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;

use hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};
use hzksh_lang_common::{binary, first_version, run_version};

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

/// The plugin of the `python` segment.
pub fn plugin() -> PythonPlugin {
    PythonPlugin
}

#[cfg(test)]
mod tests {
    use hzksh_api::DirCtx;
    use hzksh_lang_common::testing::{dir_ctx, temp, with_ctx};

    use super::*;

    fn python_text(dir: &DirCtx, env: &[(&str, &str)]) -> Option<String> {
        with_ctx(dir, env, |ctx| {
            if !Python.applies(ctx) {
                return None;
            }
            Python.render(ctx).unwrap().map(|out| out.text)
        })
    }

    #[test]
    fn python_prefers_the_active_environment() {
        let empty = dir_ctx(&[(Path::new("/x"), &[])]);
        assert_eq!(python_text(&empty, &[]), None);
        assert_eq!(
            python_text(&empty, &[("VIRTUAL_ENV", "/home/u/proj/.venv")]).as_deref(),
            Some("proj")
        );
        assert_eq!(
            python_text(
                &empty,
                &[("VIRTUAL_ENV", "/envs/ml"), ("CONDA_DEFAULT_ENV", "base")]
            )
            .as_deref(),
            Some("ml")
        );
        assert_eq!(
            python_text(&empty, &[("CONDA_DEFAULT_ENV", "base")]).as_deref(),
            Some("base")
        );
        assert_eq!(
            python_text(&empty, &[("PYENV_VERSION", "3.11.9")]).as_deref(),
            Some("3.11.9")
        );

        let root = temp("python");
        std::fs::write(root.join(".python-version"), "3.12.4\n").unwrap();
        let pinned = dir_ctx(&[(&root.join("sub"), &[]), (&root, &[".python-version"])]);
        assert_eq!(python_text(&pinned, &[]).as_deref(), Some("3.12.4"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn python_version_in_a_project() {
        let project = dir_ctx(&[(Path::new("/p"), &["pyproject.toml"])]);
        let Some(path) = std::env::var("PATH").ok() else {
            return;
        };
        if hzksh_api::find_program(&path, "python3").is_none() {
            return;
        }
        let version = python_text(&project, &[("PATH", &path)]).unwrap();
        assert!(version.starts_with('3'), "{version}");
    }

    #[test]
    fn venv_names() {
        assert_eq!(venv_name(Path::new("/a/b/venv")).as_deref(), Some("b"));
        assert_eq!(venv_name(Path::new("/a/myenv")).as_deref(), Some("myenv"));
    }
}
