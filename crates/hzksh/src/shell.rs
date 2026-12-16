//! Mutable state of a running shell.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::ShellError;
use crate::exec::jobs::{JobControl, JobTable};
use crate::exec::path_hash::PathCache;
use crate::exec::redirect::StdIo;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Var {
    pub value: String,
    pub exported: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Vars {
    map: HashMap<String, Var>,
}

impl Vars {
    /// Starts from the process environment, everything exported.
    pub fn from_env() -> Self {
        let map = std::env::vars()
            .map(|(name, value)| {
                (
                    name,
                    Var {
                        value,
                        exported: true,
                    },
                )
            })
            .collect();
        Self { map }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.map.get(name).map(|var| var.value.as_str())
    }

    /// Sets a value, keeping the export flag of an existing variable.
    pub fn set(&mut self, name: &str, value: &str) {
        let exported = self.map.get(name).is_some_and(|var| var.exported);
        self.map.insert(
            name.to_owned(),
            Var {
                value: value.to_owned(),
                exported,
            },
        );
    }

    pub fn export(&mut self, name: &str, value: Option<&str>) {
        let entry = self.map.entry(name.to_owned()).or_insert(Var {
            value: String::new(),
            exported: true,
        });
        entry.exported = true;
        if let Some(value) = value {
            entry.value = value.to_owned();
        }
    }

    pub fn unset(&mut self, name: &str) -> Option<Var> {
        self.map.remove(name)
    }

    pub fn restore(&mut self, name: &str, previous: Option<Var>) {
        match previous {
            Some(var) => self.map.insert(name.to_owned(), var),
            None => self.map.remove(name),
        };
    }

    pub fn exported(&self) -> impl Iterator<Item = (&str, &str)> {
        self.map
            .iter()
            .filter(|(_, var)| var.exported)
            .map(|(name, var)| (name.as_str(), var.value.as_str()))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Var)> {
        self.map.iter()
    }
}

/// A command implemented inside the shell (cd, export, ...).
pub type Builtin = fn(&mut Shell, &[String], &mut StdIo) -> Result<i32, ShellError>;

pub struct Shell {
    pub vars: Vars,
    pub aliases: HashMap<String, String>,
    pub builtins: HashMap<&'static str, Builtin>,
    pub cwd: PathBuf,
    pub last_status: i32,
    pub path_cache: PathCache,
    /// Set by `exit`: the REPL stops after the current line.
    pub exit_requested: Option<i32>,
    pub jobs: JobTable,
    /// `None` when not interactive: no process groups, no terminal handoff.
    pub job_control: Option<JobControl>,
    /// Pid of the last `&` job (`$!`).
    pub last_background: Option<i32>,
}

impl Shell {
    pub fn new(vars: Vars, cwd: PathBuf) -> Self {
        Self {
            vars,
            aliases: HashMap::new(),
            builtins: HashMap::new(),
            cwd,
            last_status: 0,
            path_cache: PathCache::default(),
            exit_requested: None,
            jobs: JobTable::default(),
            job_control: None,
            last_background: None,
        }
    }

    /// Value of a variable, including the specials `?` and `$`.
    pub fn var(&self, name: &str) -> Option<String> {
        match name {
            "?" => Some(self.last_status.to_string()),
            "$" => Some(std::process::id().to_string()),
            "0" => Some("hzksh".to_owned()),
            "!" => self.last_background.map(|pid| pid.to_string()),
            "PWD" => Some(self.cwd.to_string_lossy().into_owned()),
            _ => self.vars.get(name).map(str::to_owned),
        }
    }

    /// Resolves a command name to an executable using `$PATH`.
    pub fn find_executable(&mut self, name: &str) -> Option<PathBuf> {
        let path = self.vars.get("PATH").unwrap_or_default().to_owned();
        self.path_cache.lookup(name, &path, &self.cwd)
    }

    /// Changes the working directory of the shell and of the process.
    pub fn set_cwd(&mut self, target: &Path) -> Result<(), ShellError> {
        let absolute = self.cwd.join(target);
        std::env::set_current_dir(&absolute).map_err(|error| {
            ShellError::new(
                "CD_NO_SUCH_DIR",
                format!("cd: {}: {error}", target.display()),
            )
        })?;
        let old = std::mem::replace(&mut self.cwd, std::env::current_dir().unwrap_or(absolute));
        self.vars.set("OLDPWD", &old.to_string_lossy());
        let cwd = self.cwd.to_string_lossy().into_owned();
        self.vars.export("PWD", Some(&cwd));
        Ok(())
    }
}
