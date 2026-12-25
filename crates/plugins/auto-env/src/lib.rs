//! `auto-env`: entering a project puts its tools on `PATH`, leaving it takes
//! them off. No shims, no activate scripts:
//!
//! - `venv`: the nearest `.venv` (this directory or a parent) is activated
//!   (`VIRTUAL_ENV` and its `bin`), unless one was activated by hand.
//! - `mise`: what `mise env --json` gives, when `mise` is installed and a
//!   `mise.toml`, `.mise.toml` or `.tool-versions` is found.
//! - `asdf`: without `mise`, the versions in `.tool-versions` files (the
//!   nearest per tool, then `~/.tool-versions`) from `~/.asdf/installs`.
//!
//! ```toml
//! [plugins.auto-env]
//! venv = true
//! mise = true
//! asdf = true
//! ```

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use std::time::Duration;

use hzksh_api::{Hook, HookEvent, Plugin, PluginConfig, PluginError, Registry, Shell};
use hzksh_seg_common::output_within;

/// `PATH` entries this plugin added, `:`-separated (not exported).
const ADDED_PATH: &str = "HZKSH_AUTO_ENV_PATH";
/// Variables this plugin set, `:`-separated (not exported).
const ADDED_VARS: &str = "HZKSH_AUTO_ENV_VARS";
/// Plus a variable's name: what it was before this plugin set it (not
/// exported), `x` or `s` (exported or not) followed by the value.
const SAVED: &str = "HZKSH_AUTO_ENV_SAVED_";

/// Gives back what `name` was before this plugin set it.
fn restore(shell: &mut dyn Shell, name: &str) {
    let saved = format!("{SAVED}{name}");
    let previous = shell.var(&saved);
    shell.unset_var(&saved);
    shell.unset_var(name);
    let Some(previous) = previous else {
        return;
    };
    if let Some(value) = previous.strip_prefix('x') {
        shell.set_var(name, value, true);
    } else if let Some(value) = previous.strip_prefix('s') {
        shell.set_var(name, value, false);
    }
}

/// Remembers `name`'s value, if it has one, before it is overridden.
fn save(shell: &mut dyn Shell, name: &str) {
    let Some(value) = shell.var(name) else {
        return;
    };
    let exported = shell.env().iter().any(|(own, _)| own == name);
    let flag = if exported { 'x' } else { 's' };
    shell.set_var(&format!("{SAVED}{name}"), &format!("{flag}{value}"), false);
}

pub struct AutoEnv;

impl Plugin for AutoEnv {
    fn name(&self) -> &'static str {
        "auto-env"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        registry.hook(Activate {
            venv: config.bool("venv", true),
            mise: config.bool("mise", true),
            asdf: config.bool("asdf", true),
        });
        Ok(())
    }
}

/// What a project asks for: directories to put first on `PATH` and
/// variables to export.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Env {
    pub path: Vec<String>,
    pub vars: BTreeMap<String, String>,
}

/// The nearest `.venv` with a `bin` directory, from `dir` up.
pub fn find_venv(dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .map(|dir| dir.join(".venv"))
        .find(|venv| venv.join("bin/python").exists() || venv.join("bin/activate").is_file())
}

/// `tool -> version` from the `.tool-versions` files from `dir` up, then
/// `home`'s; the nearest file wins for each tool.
pub fn tool_versions(dir: &Path, home: Option<&Path>) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let files = dir
        .ancestors()
        .map(|dir| dir.join(".tool-versions"))
        .chain(home.map(|home| home.join(".tool-versions")));
    for file in files {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or_default();
            let mut words = line.split_whitespace();
            let (Some(tool), Some(version)) = (words.next(), words.next()) else {
                continue;
            };
            found
                .entry(tool.to_owned())
                .or_insert_with(|| version.to_owned());
        }
    }
    found
}

/// The `bin` directories of the asdf installs `versions` name, the ones
/// that exist under `data` (`~/.asdf`).
pub fn asdf_bins(data: &Path, versions: &BTreeMap<String, String>) -> Vec<String> {
    versions
        .iter()
        .map(|(tool, version)| data.join("installs").join(tool).join(version).join("bin"))
        .filter(|bin| bin.is_dir())
        .map(|bin| bin.to_string_lossy().into_owned())
        .collect()
}

/// A mise config from `dir` up: `mise.toml`, `.mise.toml`, `.tool-versions`.
fn has_mise_config(dir: &Path) -> bool {
    dir.ancestors().any(|dir| {
        [
            "mise.toml",
            ".mise.toml",
            ".tool-versions",
            ".config/mise.toml",
        ]
        .iter()
        .any(|name| dir.join(name).is_file())
    })
}

/// `mise env --json` output turned into an [`Env`]: `PATH` entries that
/// `base_path` lacks become `path`, the rest `vars`.
pub fn mise_env(json: &str, base_path: &str) -> Env {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(json) else {
        return Env::default();
    };
    let mut env = Env::default();
    for (name, value) in map {
        let serde_json::Value::String(value) = value else {
            continue;
        };
        if name == "PATH" {
            env.path = value
                .split(':')
                .filter(|entry| !entry.is_empty() && !base_path.split(':').any(|b| b == *entry))
                .map(str::to_owned)
                .collect();
            continue;
        }
        env.vars.insert(name, value);
    }
    env
}

/// `path` without one occurrence of each entry in `added`.
pub fn remove_entries(path: &str, added: &[&str]) -> String {
    let mut left: Vec<&str> = added.to_vec();
    path.split(':')
        .filter(|entry| match left.iter().position(|a| a == entry) {
            Some(index) => {
                left.remove(index);
                false
            }
            None => true,
        })
        .collect::<Vec<_>>()
        .join(":")
}

const MISE_LIMIT: Duration = Duration::from_millis(1500);

struct Activate {
    venv: bool,
    mise: bool,
    asdf: bool,
}

impl Activate {
    fn wanted(&self, shell: &dyn Shell, dir: &Path, base_path: &str, ours: &[String]) -> Env {
        let mut env = Env::default();
        let manual_venv =
            shell.var("VIRTUAL_ENV").is_some() && !ours.iter().any(|v| v == "VIRTUAL_ENV");
        if self.venv
            && !manual_venv
            && let Some(venv) = find_venv(dir)
        {
            env.path
                .push(venv.join("bin").to_string_lossy().into_owned());
            env.vars
                .insert("VIRTUAL_ENV".into(), venv.to_string_lossy().into_owned());
        }
        let mise = match self.mise && has_mise_config(dir) {
            true => hzksh_api::process(shell, "mise"),
            false => None,
        };
        if let Some(mut command) = mise {
            command.args(["env", "--json"]).env("PATH", base_path);
            // A `cd` waits for this answer.
            if let Some(output) = output_within(&mut command, MISE_LIMIT) {
                let found = mise_env(&String::from_utf8_lossy(&output.stdout), base_path);
                env.path.extend(found.path);
                env.vars.extend(found.vars);
            }
            return env;
        }
        if self.asdf {
            let home = shell.var("HOME").map(PathBuf::from);
            let data = shell
                .var("ASDF_DATA_DIR")
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(".asdf")));
            if let Some(data) = data {
                env.path
                    .extend(asdf_bins(&data, &tool_versions(dir, home.as_deref())));
            }
        }
        env
    }
}

impl Hook for Activate {
    fn call(&self, event: &HookEvent<'_>, shell: &mut dyn Shell) -> Result<(), PluginError> {
        let dir = match event {
            HookEvent::Ready => shell.cwd().to_path_buf(),
            HookEvent::Chpwd { new, .. } => new.to_path_buf(),
            _ => return Ok(()),
        };
        let added_path = shell.var(ADDED_PATH).unwrap_or_default();
        let added: Vec<&str> = added_path.split(':').filter(|e| !e.is_empty()).collect();
        let ours: Vec<String> = shell
            .var(ADDED_VARS)
            .unwrap_or_default()
            .split(':')
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect();
        let base_path = remove_entries(&shell.var("PATH").unwrap_or_default(), &added);
        let env = self.wanted(shell, &dir, &base_path, &ours);
        for name in &ours {
            if !env.vars.contains_key(name) {
                restore(shell, name);
            }
        }
        for (name, value) in &env.vars {
            if !ours.contains(name) {
                save(shell, name);
            }
            shell.set_var(name, value, true);
        }
        let path = match env.path.is_empty() {
            true => base_path,
            false => format!("{}:{base_path}", env.path.join(":")),
        };
        // Setting PATH makes the shell rescan it: only when it changed.
        if shell.var("PATH").as_deref() != Some(path.as_str()) {
            shell.set_var("PATH", &path, true);
        }
        let new_added = env.path.join(":");
        if new_added != added_path {
            shell.set_var(ADDED_PATH, &new_added, false);
        }
        let names: Vec<&str> = env.vars.keys().map(String::as_str).collect();
        if names.join(":") != ours.join(":") {
            shell.set_var(ADDED_VARS, &names.join(":"), false);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hzksh-autoenv-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Variables as `(value, exported)`.
    struct FakeShell(PathBuf, std::collections::HashMap<String, (String, bool)>);

    impl Shell for FakeShell {
        fn cwd(&self) -> &Path {
            &self.0
        }
        fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
            self.0 = path.to_path_buf();
            Ok(())
        }
        fn var(&self, name: &str) -> Option<String> {
            self.1.get(name).map(|(value, _)| value.clone())
        }
        fn set_var(&mut self, name: &str, value: &str, export: bool) {
            let export = export || self.1.get(name).is_some_and(|(_, e)| *e);
            self.1.insert(name.to_owned(), (value.to_owned(), export));
        }
        fn unset_var(&mut self, name: &str) {
            self.1.remove(name);
        }
        fn last_status(&self) -> i32 {
            0
        }
        fn history(&self, _: usize) -> Vec<String> {
            Vec::new()
        }
        fn env(&self) -> Vec<(String, String)> {
            self.1
                .iter()
                .filter(|(_, (_, exported))| *exported)
                .map(|(name, (value, _))| (name.clone(), value.clone()))
                .collect()
        }
    }

    #[test]
    fn leaving_restores_what_was_there() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp("restore");
        let (bin, app) = (root.join("bin"), root.join("app"));
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("mise.toml"), "").unwrap();
        let mise = bin.join("mise");
        std::fs::write(
            &mise,
            "#!/bin/sh\necho '{\"JAVA_HOME\":\"/project/jdk\",\"NEW\":\"1\"}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&mise, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut shell = FakeShell(root.clone(), Default::default());
        shell.set_var("PATH", &bin.to_string_lossy(), true);
        shell.set_var("JAVA_HOME", "/rc/jdk", true);
        let hook = Activate {
            venv: false,
            mise: true,
            asdf: false,
        };
        for (dir, java, new) in [
            (&app, "/project/jdk", Some("1")),
            (&app, "/project/jdk", Some("1")),
            (&root, "/rc/jdk", None),
        ] {
            let event = HookEvent::Chpwd {
                old: &root,
                new: dir,
            };
            hook.call(&event, &mut shell).unwrap();
            assert_eq!(shell.var("JAVA_HOME").as_deref(), Some(java));
            assert_eq!(shell.var("NEW").as_deref(), new);
        }
        assert!(shell.env().iter().any(|(name, _)| name == "JAVA_HOME"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn finds_the_nearest_venv() {
        let root = temp("venv");
        std::fs::create_dir_all(root.join("app/.venv/bin")).unwrap();
        std::fs::write(root.join("app/.venv/bin/activate"), "").unwrap();
        std::fs::create_dir_all(root.join("app/src/deep")).unwrap();
        assert_eq!(
            find_venv(&root.join("app/src/deep")),
            Some(root.join("app/.venv"))
        );
        assert_eq!(find_venv(&root), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn nearest_tool_versions_win_and_only_installed_bins_count() {
        let root = temp("asdf");
        let home = root.join("home");
        let project = root.join("p/sub");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            home.join(".tool-versions"),
            "nodejs 20.0.0\npython 3.12.0\n",
        )
        .unwrap();
        std::fs::write(root.join("p/.tool-versions"), "nodejs 22.1.0 # pinned\n").unwrap();
        let versions = tool_versions(&project, Some(&home));
        assert_eq!(versions["nodejs"], "22.1.0");
        assert_eq!(versions["python"], "3.12.0");
        let data = root.join("asdf");
        std::fs::create_dir_all(data.join("installs/nodejs/22.1.0/bin")).unwrap();
        assert_eq!(
            asdf_bins(&data, &versions),
            [data.join("installs/nodejs/22.1.0/bin").to_string_lossy()]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn mise_path_keeps_only_new_entries() {
        let env = mise_env(
            r#"{"PATH":"/m/node/bin:/usr/bin:/bin","NODE_ENV":"dev"}"#,
            "/usr/bin:/bin",
        );
        assert_eq!(env.path, ["/m/node/bin"]);
        assert_eq!(env.vars["NODE_ENV"], "dev");
    }

    #[test]
    fn removes_one_occurrence_per_added_entry() {
        assert_eq!(
            remove_entries("/v/bin:/usr/bin:/v/bin", &["/v/bin"]),
            "/usr/bin:/v/bin"
        );
        assert_eq!(remove_entries("/usr/bin", &[]), "/usr/bin");
    }
}
