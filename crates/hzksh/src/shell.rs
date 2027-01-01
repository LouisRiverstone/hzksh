//! Mutable state of a running shell.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hzksh_api::{HookEvent, Key, PluginError};

use crate::ShellError;
use crate::config::Config;
use crate::exec::jobs::{JobControl, JobTable};
use crate::exec::path_hash::PathCache;
use crate::exec::redirect::StdIo;
use crate::plugin_host::PluginHost;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Var {
    pub value: String,
    pub exported: bool,
    /// `readonly` / `declare -r`: assignments and `unset` fail.
    pub readonly: bool,
    /// `declare -i`: assigned values are evaluated as arithmetic.
    pub integer: bool,
    /// The elements of an array. `value` mirrors element 0 (key `0`), which
    /// is what `$name` reads.
    pub array: Option<Array>,
    /// `declare -l` / `-u`: assigned values change case.
    pub case: Option<LetterCase>,
    /// `declare -n`: `value` names another variable, which every read and
    /// write of this one reaches instead.
    pub reference: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LetterCase {
    Lower,
    Upper,
}

impl LetterCase {
    fn apply(self, text: &str) -> String {
        match self {
            LetterCase::Lower => text.to_lowercase(),
            LetterCase::Upper => text.to_uppercase(),
        }
    }
}

/// How many `declare -n` references are followed before giving up (a loop).
const MAX_REFERENCES: usize = 8;

/// The elements of an array variable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Array {
    /// `a=(x y)`, `a[3]=z`: may have holes.
    Indexed(BTreeMap<usize, String>),
    /// `declare -A m; m[key]=value`
    Assoc(BTreeMap<String, String>),
}

impl Array {
    pub fn get(&self, key: &str) -> Option<&String> {
        match self {
            Array::Indexed(map) => map.get(&key.parse::<usize>().ok()?),
            Array::Assoc(map) => map.get(key),
        }
    }

    pub fn values(&self) -> Vec<String> {
        match self {
            Array::Indexed(map) => map.values().cloned().collect(),
            Array::Assoc(map) => map.values().cloned().collect(),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Array::Indexed(map) => map.len(),
            Array::Assoc(map) => map.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn keys(&self) -> Vec<String> {
        match self {
            Array::Indexed(map) => map.keys().map(usize::to_string).collect(),
            Array::Assoc(map) => map.keys().cloned().collect(),
        }
    }

    fn insert(&mut self, key: &str, value: String) {
        match self {
            Array::Indexed(map) => {
                if let Ok(index) = key.parse::<usize>() {
                    map.insert(index, value);
                }
            }
            Array::Assoc(map) => {
                map.insert(key.to_owned(), value);
            }
        }
    }

    fn remove(&mut self, key: &str) {
        match self {
            Array::Indexed(map) => {
                if let Ok(index) = key.parse::<usize>() {
                    map.remove(&index);
                }
            }
            Array::Assoc(map) => {
                map.remove(key);
            }
        }
    }

    /// The index after the last element, where `a+=(x)` appends.
    fn next_index(&self) -> usize {
        match self {
            Array::Indexed(map) => map.keys().next_back().map_or(0, |last| last + 1),
            Array::Assoc(_) => 0,
        }
    }
}

impl Var {
    /// `value` follows element 0 after an array changes.
    fn sync(&mut self) {
        if let Some(array) = &self.array {
            self.value = array.get("0").cloned().unwrap_or_default();
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Vars {
    map: HashMap<String, Var>,
    /// `OPTIND` was written since `getopts` last ran, which starts it over.
    pub optind_assigned: bool,
}

impl Vars {
    /// Starts from the process environment, everything exported.
    pub fn from_env() -> Self {
        let map = std::env::vars_os()
            .map(|(name, value)| {
                (
                    crate::bytes::from_os(&name),
                    Var {
                        value: crate::bytes::from_os(&value),
                        exported: true,
                        ..Var::default()
                    },
                )
            })
            .collect();
        Self {
            map,
            optind_assigned: false,
        }
    }

    /// The variable `name` stands for: itself, or what a `declare -n`
    /// reference points to.
    pub fn target<'a>(&self, name: &'a str) -> Cow<'a, str> {
        let mut current = Cow::Borrowed(name);
        for _ in 0..MAX_REFERENCES {
            let Some(var) = self.map.get(current.as_ref()) else {
                return current;
            };
            if !var.reference || var.value.is_empty() {
                return current;
            }
            current = Cow::Owned(var.value.clone());
        }
        current
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        let name = self.target(name);
        self.map.get(name.as_ref()).map(|var| var.value.as_str())
    }

    /// Sets a value, keeping the attributes of an existing variable. A
    /// readonly variable keeps its value (see `exec::assign` for the error).
    pub fn set(&mut self, name: &str, value: &str) {
        let name = self.target(name).into_owned();
        self.note_assigned(&name);
        let entry = self.map.entry(name).or_default();
        if entry.readonly {
            return;
        }
        let value = match entry.case {
            Some(case) => Cow::Owned(case.apply(value)),
            None => Cow::Borrowed(value),
        };
        let value = value.as_ref();
        entry.value = value.to_owned();
        // `a=x` on an array sets element 0.
        if let Some(array) = &mut entry.array {
            array.insert("0", value.to_owned());
        }
    }

    /// `name+=suffix` in place, without copying the value. False, and
    /// nothing changes, when the new value is not just the old one plus
    /// `suffix`: unset, readonly, `declare -l`/`-u` or an array.
    pub fn append(&mut self, name: &str, suffix: &str) -> bool {
        let name = self.target(name).into_owned();
        let Some(var) = self.map.get_mut(&name) else {
            return false;
        };
        if var.readonly || var.case.is_some() || var.array.is_some() {
            return false;
        }
        var.value.push_str(suffix);
        self.note_assigned(&name);
        true
    }

    /// The variable that carries `export -f name` to child processes, in
    /// the form bash reads too.
    pub fn function_var(name: &str) -> String {
        format!("BASH_FUNC_{name}%%")
    }

    /// Whether `name` is such a variable, kept out of `export` listings.
    pub fn is_function_var(name: &str) -> bool {
        name.starts_with("BASH_FUNC_") && name.ends_with("%%")
    }

    fn note_assigned(&mut self, name: &str) {
        if name == "OPTIND" {
            self.optind_assigned = true;
        }
    }

    pub fn export(&mut self, name: &str, value: Option<&str>) {
        self.note_assigned(name);
        let entry = self.map.entry(name.to_owned()).or_default();
        entry.exported = true;
        if let Some(value) = value.filter(|_| !entry.readonly) {
            entry.value = value.to_owned();
        }
    }

    pub fn get_var(&self, name: &str) -> Option<&Var> {
        let name = self.target(name);
        self.map.get(name.as_ref())
    }

    /// The variable called `name`, without following a `declare -n`
    /// reference.
    pub fn get_own(&self, name: &str) -> Option<&Var> {
        self.map.get(name)
    }

    /// The variable's attributes to change, created empty when missing.
    pub fn attributes(&mut self, name: &str) -> &mut Var {
        let name = self.target(name).into_owned();
        self.map.entry(name).or_default()
    }

    /// `declare -n name=target`: `name` itself becomes the reference.
    pub fn set_reference(&mut self, name: &str, target: Option<&str>) {
        let var = self.map.entry(name.to_owned()).or_default();
        var.reference = true;
        if let Some(target) = target {
            var.value = target.to_owned();
        }
    }

    pub fn is_readonly(&self, name: &str) -> bool {
        let name = self.target(name);
        self.map.get(name.as_ref()).is_some_and(|var| var.readonly)
    }

    pub fn array(&self, name: &str) -> Option<&Array> {
        let name = self.target(name);
        self.map
            .get(name.as_ref())
            .and_then(|var| var.array.as_ref())
    }

    pub fn is_assoc(&self, name: &str) -> bool {
        matches!(self.array(name), Some(Array::Assoc(_)))
    }

    /// `name[key]=value`. A plain variable becomes an array whose element 0
    /// is its old value.
    pub fn set_element(&mut self, name: &str, key: &str, value: &str) {
        let name = self.target(name).into_owned();
        let var = self.map.entry(name).or_default();
        if var.readonly {
            return;
        }
        let array = var.array.get_or_insert_with(|| {
            let mut map = BTreeMap::new();
            if !var.value.is_empty() {
                map.insert(0, var.value.clone());
            }
            Array::Indexed(map)
        });
        let value = var
            .case
            .map_or_else(|| value.to_owned(), |case| case.apply(value));
        array.insert(key, value);
        var.sync();
    }

    /// `name=(...)` or, with `append`, `name+=(...)`. Items with a key
    /// (`[k]=v`) go there; the others follow the previous item.
    pub fn set_list(&mut self, name: &str, items: Vec<(Option<String>, String)>, append: bool) {
        let name = self.target(name).into_owned();
        let var = self.map.entry(name).or_default();
        if var.readonly {
            return;
        }
        let assoc = matches!(var.array, Some(Array::Assoc(_)));
        let mut array = match (append, var.array.take()) {
            (true, Some(array)) => array,
            (true, None) if !var.value.is_empty() => {
                Array::Indexed(BTreeMap::from([(0, var.value.clone())]))
            }
            _ if assoc => Array::Assoc(BTreeMap::new()),
            _ => Array::Indexed(BTreeMap::new()),
        };
        // An item without a key goes after the previous item's index.
        let mut next = array.next_index();
        for (key, value) in items {
            let key = key.unwrap_or_else(|| next.to_string());
            if let Ok(index) = key.parse::<usize>() {
                next = index + 1;
            }
            let value = var.case.map_or(value.clone(), |case| case.apply(&value));
            array.insert(&key, value);
        }
        var.array = Some(array);
        var.sync();
    }

    /// `declare -a` / `declare -A`: an empty array, unless one exists.
    pub fn declare_array(&mut self, name: &str, assoc: bool) {
        let name = self.target(name).into_owned();
        let var = self.map.entry(name).or_default();
        if var.array.is_some() {
            return;
        }
        var.array = Some(match assoc {
            true => Array::Assoc(BTreeMap::new()),
            false if var.value.is_empty() => Array::Indexed(BTreeMap::new()),
            false => Array::Indexed(BTreeMap::from([(0, var.value.clone())])),
        });
    }

    /// `unset 'name[key]'`
    pub fn unset_element(&mut self, name: &str, key: &str) {
        let name = self.target(name).into_owned();
        let Some(var) = self.map.get_mut(&name).filter(|var| !var.readonly) else {
            return;
        };
        match &mut var.array {
            Some(array) => array.remove(key),
            None if key == "0" => var.value.clear(),
            None => {}
        }
        var.sync();
    }

    pub fn unset(&mut self, name: &str) -> Option<Var> {
        self.note_assigned(name);
        self.map.remove(name)
    }

    pub fn restore(&mut self, name: &str, previous: Option<Var>) {
        match previous {
            Some(var) => self.map.insert(name.to_owned(), var),
            None => self.map.remove(name),
        };
    }

    /// Exported variables; arrays have no place in the environment.
    pub fn exported(&self) -> impl Iterator<Item = (&str, &str)> {
        self.map
            .iter()
            .filter(|(_, var)| var.exported && var.array.is_none())
            .map(|(name, var)| (name.as_str(), var.value.as_str()))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &Var)> {
        self.map.iter()
    }
}

/// A command implemented inside the shell (cd, export, ...).
pub type Builtin = fn(&mut Shell, &[String], &mut StdIo) -> Result<i32, ShellError>;

/// Control flow leaving the command being run: `return`, `break`,
/// `continue`. Lists stop while it is set; whoever it targets clears it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Return(i32),
    /// Levels of loops still to leave.
    Break(usize),
    Continue(usize),
}

/// Plugins put off until a script needs one of their commands.
pub struct DeferredPlugins {
    pub plugins: &'static [Box<dyn hzksh_api::Plugin>],
    pub config_file: PathBuf,
}

/// Options changed with `set`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// `shopt autocd`: a directory typed as a command changes to it (on).
    pub autocd: bool,
    /// `-e`: a failing command ends the shell.
    pub errexit: bool,
    /// `-a`: every assigned variable is exported.
    pub allexport: bool,
    /// `-E`: functions and subshells run the `ERR` trap too.
    pub errtrace: bool,
    /// `-u`: expanding an unset variable is an error.
    pub nounset: bool,
    /// `-x`: each command is printed before it runs.
    pub xtrace: bool,
    /// `-o pipefail`: a pipeline fails when any of its commands fails.
    pub pipefail: bool,
    /// `-C`: `>` does not overwrite an existing file (`>|` does).
    pub noclobber: bool,
    /// `-f`: no filename globbing.
    pub noglob: bool,
    /// `shopt nullglob`: a glob without matches expands to nothing.
    pub nullglob: bool,
    /// `shopt failglob`: a glob without matches is an error. On by default
    /// only in the interactive shell, where it catches typos.
    pub failglob: bool,
    /// `shopt dotglob`: wildcards match hidden names.
    pub dotglob: bool,
    /// `shopt nocaseglob`: globs ignore case.
    pub nocaseglob: bool,
    /// `shopt nocasematch`: `case`, `[[ == ]]` and `=~` ignore case.
    pub nocasematch: bool,
    /// `set -o posix` (and scripts for sh or bash): unquoted expansions
    /// are split on `IFS` and globbed, `echo` keeps backslashes unless
    /// given `-e`, and builtins in a pipeline run in a subshell.
    pub posix: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            autocd: true,
            allexport: false,
            errtrace: false,
            errexit: false,
            nounset: false,
            xtrace: false,
            pipefail: false,
            noclobber: false,
            noglob: false,
            nullglob: false,
            failglob: false,
            dotglob: false,
            nocaseglob: false,
            nocasematch: false,
            posix: false,
        }
    }
}

impl Options {
    /// The `set` options of `before`, keeping the `shopt` ones as they are.
    pub fn restore_set(&mut self, before: Options) {
        *self = Options {
            autocd: self.autocd,
            nullglob: self.nullglob,
            failglob: self.failglob,
            dotglob: self.dotglob,
            nocaseglob: self.nocaseglob,
            nocasematch: self.nocasematch,
            ..before
        };
    }

    /// The flags that are on, as `$-` shows them.
    pub fn flags(&self) -> String {
        [
            (self.allexport, 'a'),
            (self.errexit, 'e'),
            (self.nounset, 'u'),
            (self.xtrace, 'x'),
            (self.noclobber, 'C'),
            (self.noglob, 'f'),
            (self.errtrace, 'E'),
        ]
        .iter()
        .filter(|(on, _)| *on)
        .map(|(_, flag)| *flag)
        .collect()
    }
}

/// What a user `bind` runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserBinding {
    pub key: Key,
    pub command: String,
    /// `bind --edit`: open the current buffer in `command` instead.
    pub edit: bool,
}

/// What Tab offers after a command, from `complete`.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CompleteSpec {
    /// `-W`: these words.
    pub words: Vec<String>,
    /// `-d`: directories.
    pub dirs: bool,
    /// `-f`: files and directories.
    pub files: bool,
    /// `-F`: a shell function that fills `COMPREPLY`.
    pub function: Option<String>,
}

/// The command history the editor keeps.
pub trait HistoryStore {
    /// `(number, command)` newest first: `limit` entries, only those run in
    /// `dir` when one is given.
    fn entries(&self, limit: usize, dir: Option<&Path>) -> Vec<(i64, String)>;
    /// The commands alone, newest first.
    fn commands(&self, limit: usize, dir: Option<&Path>) -> Vec<String> {
        self.entries(limit, dir)
            .into_iter()
            .map(|(_, command)| command)
            .collect()
    }
    /// The entries with their run details, newest first.
    fn detailed(&self, limit: usize) -> Vec<hzksh_api::HistoryEntry> {
        self.commands(limit, None)
            .into_iter()
            .map(|command| hzksh_api::HistoryEntry {
                command,
                ..hzksh_api::HistoryEntry::default()
            })
            .collect()
    }
    /// Removes every entry.
    fn clear(&self) -> Result<(), String>;
    /// Removes entry `number`; `false` when there is none.
    fn delete(&self, number: i64) -> Result<bool, String>;
}

pub type HistoryReader = Box<dyn HistoryStore>;

/// Lists every command name, `$PATH` included (the editor's index).
pub type CommandLister = Box<dyn Fn() -> Vec<String>>;

/// A `$(...)` run by the shell process: `exec` there must not replace it
/// or leave its redirections behind.
pub struct InProcess {
    /// A fork of the substitution has another pid and is free to `exec`.
    pub pid: u32,
    /// Standard streams `exec` redirected, to put back: `None` was closed.
    pub replaced: Vec<(i32, Option<std::os::fd::OwnedFd>)>,
    /// `exec command` ran: the substitution's `EXIT` trap does not.
    pub execed: bool,
}

impl Shell {
    /// The substitution this very process is running, if any.
    pub fn in_process(&mut self) -> Option<&mut InProcess> {
        self.substitution
            .as_mut()
            .filter(|running| running.pid == std::process::id())
    }
}

pub struct Shell {
    pub vars: Vars,
    pub aliases: HashMap<String, String>,
    /// The plugin behind each plugin alias; the user's own are not here.
    pub alias_owners: HashMap<String, &'static str>,
    pub builtins: HashMap<&'static str, Builtin>,
    /// Builtins turned off with `enable -n`.
    pub disabled_builtins: HashMap<&'static str, Builtin>,
    pub cwd: PathBuf,
    pub last_status: i32,
    pub path_cache: PathCache,
    /// Secret values read for `with` and `[secrets] for` (memory only).
    pub vault: crate::vault::Cache,
    /// What `remind` and `later` left waiting.
    pub later: Vec<crate::builtins::later::Pending>,
    /// The ssh forwardings `tunnel` opened.
    pub tunnels: Vec<crate::builtins::tunnel::Tunnel>,
    /// File operations noted before they run, for `undo`.
    pub undo: crate::builtins::undo::Recorder,
    /// Set by `exit`: the REPL stops after the current line.
    pub exit_requested: Option<i32>,
    pub jobs: JobTable,
    /// `None` when not interactive: no process groups, no terminal handoff.
    pub job_control: Option<JobControl>,
    /// Set in a `complete -F` child: nothing it starts gets a process group
    /// of its own, so killing that child's group ends all of it.
    pub keep_group: bool,
    /// Pid of the last `&` job (`$!`).
    pub last_background: Option<i32>,
    pub plugins: Arc<PluginHost>,
    pub abbreviations: HashMap<String, String>,
    /// What keeps a line out of the history (`[history] ignore` included).
    pub secrets: crate::secrets::Secrets,
    /// The `.hzksh.toml` of the project the shell is in.
    pub projects: crate::project::Projects,
    /// The environment profile on (`profile use`, `[profiles] dirs`).
    pub profiles: crate::profiles::Profiles,
    /// Functions read from the config directory on their first call.
    pub autoload: crate::autoload::Functions,
    /// Abbreviations that expand anywhere in the line (`abbr -g`).
    pub global_abbreviations: std::collections::HashSet<String>,
    /// The plugin that defined each of the plugins' abbreviations.
    pub abbr_owners: HashMap<String, &'static str>,
    pub user_bindings: Vec<UserBinding>,
    /// `[terminal] keep_output`: the pty lines write through, and what the
    /// last lines wrote (`out`, Alt+O).
    pub capture: Option<crate::capture::Capture>,
    pub config: Config,
    /// How long the last command line took (for the prompt).
    pub last_duration: Option<std::time::Duration>,
    /// How long the last command usually takes, from the history.
    pub usual_duration: Option<std::time::Duration>,
    /// The last line typed at the prompt that failed, with its status
    /// (for `fix`).
    pub last_failed: Option<(String, i32)>,
    /// What the history keeps instead of the line just typed (`fix` keeps
    /// the command it ran).
    pub history_rewrite: Option<String>,
    /// Text the next prompt starts with, to edit (`cheat`).
    pub next_line: Option<String>,
    /// Supplies history to plugins once the line editor exists.
    pub history: Option<HistoryReader>,
    /// The editor's history session: the commands typed in this shell.
    pub history_session: Option<i64>,
    /// Set by the interactive shell; without it only the shell's own names
    /// are known (no `$PATH` scan).
    pub command_lister: Option<CommandLister>,
    pub functions: HashMap<String, Arc<crate::parse::ast::Command>>,
    /// The plugins a script has not loaded yet.
    pub deferred_plugins: Option<DeferredPlugins>,
    /// Where each function from a script was defined, for its errors.
    pub function_places: HashMap<String, crate::error::Place>,
    /// `$1`, `$2`, ...
    pub positional: Vec<String>,
    /// `$0`: the shell, or the script being run.
    pub arg0: String,
    /// The shell's process id: `$$`, the same in subshells.
    pub pid: u32,
    /// `$PPID`: the parent of the shell, also fixed at startup.
    pub ppid: i32,
    /// Flags `$-` shows besides the options: `c` when running `-c`.
    pub invocation_flags: String,
    pub flow: Option<Flow>,
    /// One frame per running function: values `local` hid, to restore.
    pub local_frames: Vec<Vec<(String, Option<Var>)>>,
    /// How many of `sources` are the script being run, not a `source`:
    /// `return` does not leave those.
    pub script_sources: usize,
    /// `local -`: function depth and the options to give back there.
    pub local_options: Vec<(usize, Options)>,
    /// `eval`, `source` and `$(...)` running inside one another.
    pub nesting: usize,
    /// Loops being run, for `break`/`continue` outside of one.
    pub loop_depth: usize,
    pub options: Options,
    pub traps: crate::builtins::trap::Traps,
    /// Above zero while running a condition (`if`, `while`, the left side
    /// of `&&`/`||`, `!`): failures there are tests, not errors for
    /// `set -e` or the `ERR` trap.
    pub condition_depth: usize,
    /// The `ERR` trap and `set -e` already handled the current failure:
    /// the block around it must not handle it again.
    pub failure_handled: bool,
    /// Status of the last `$(...)` of the command being expanded.
    pub substitution_status: Option<i32>,
    /// `pushd` entries below the current directory, most recent first.
    pub dir_stack: Vec<PathBuf>,
    /// Line of the script being run (`$LINENO`).
    pub lineno: usize,
    /// Where `getopts` stopped.
    pub getopts: crate::builtins::getopts::Cursor,
    /// `<(cmd)` / `>(cmd)` of the running commands: the shell's end of each
    /// pipe and the process at the other end.
    pub proc_subs: Vec<(std::os::fd::OwnedFd, nix::unistd::Pid)>,
    /// Processes of finished `<(...)` / `>(...)` not reaped yet.
    pub proc_sub_pids: Vec<nix::unistd::Pid>,
    /// Descriptors 3 and up opened with `exec 3>file`.
    pub fds: crate::exec::redirect::ShellFds,
    /// Functions being run, innermost last, each with the line it was
    /// called from (`FUNCNAME`, `caller`).
    pub calls: Vec<(String, usize)>,
    /// Files being run by `source` (or as the script), innermost last
    /// (`BASH_SOURCE`).
    pub sources: Vec<String>,
    /// How many subshells deep this copy of the shell runs: `$(...)`,
    /// `( )`, pipelines and `&` each add one (`HZKSH_SUBSHELL`).
    pub subshell: usize,
    /// Set while this process runs a `$(...)` itself, without a fork.
    pub substitution: Option<InProcess>,
    /// Started as a login shell (`-l`, or `argv[0]` starting with `-`).
    pub login: bool,
    /// `exit` (or Ctrl+D) already warned about jobs: the next one leaves.
    pub exit_warned: bool,
    /// Names of every compiled plugin, on or off: what `[plugins]` may hold.
    pub plugin_names: Vec<&'static str>,
    /// What the interactive shell tells the terminal; off in scripts.
    pub terminal: crate::terminal::Integration,
    /// A `hzksh_*` hook function is running: hooks do not nest.
    running_hook: bool,
    /// `complete` definitions, by command name.
    pub completions: HashMap<String, CompleteSpec>,
    /// When the shell started (`$SECONDS`, `printf '%(...)T' -2`).
    pub started: std::time::Instant,
    /// State of the `$RANDOM` generator.
    random: std::cell::Cell<u64>,
}

/// `path` with `.` and `a/..` taken off as text, without looking at the
/// disk (so a link stays a link).
fn lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Time since 1970.
fn epoch() -> std::time::Duration {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
}

/// A non-zero seed for `$RANDOM` from the clock and the pid.
fn random_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let seed = (nanos as u64) ^ (u64::from(std::process::id()) << 32);
    seed | 1
}

/// `$SRANDOM`: 32 bits from the system, which no seed repeats.
fn system_random() -> Option<u32> {
    let mut bytes = [0; 4];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").ok()?, &mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

impl Shell {
    pub fn new(vars: Vars, cwd: PathBuf) -> Self {
        Self {
            vars,
            aliases: HashMap::new(),
            last_failed: None,
            history_rewrite: None,
            next_line: None,
            projects: crate::project::Projects::default(),
            profiles: crate::profiles::Profiles::default(),
            autoload: crate::autoload::Functions::default(),
            global_abbreviations: std::collections::HashSet::new(),
            abbr_owners: HashMap::new(),
            secrets: crate::secrets::Secrets::default(),
            alias_owners: HashMap::new(),
            builtins: HashMap::new(),
            disabled_builtins: HashMap::new(),
            cwd,
            last_status: 0,
            path_cache: PathCache::default(),
            vault: crate::vault::Cache::default(),
            later: Vec::new(),
            tunnels: Vec::new(),
            exit_requested: None,
            jobs: JobTable::default(),
            job_control: None,
            keep_group: false,
            last_background: None,
            plugins: Arc::new(PluginHost::empty()),
            abbreviations: HashMap::new(),
            user_bindings: Vec::new(),
            capture: None,
            history: None,
            history_session: None,
            command_lister: None,
            config: Config::default(),
            last_duration: None,
            usual_duration: None,
            functions: HashMap::new(),
            deferred_plugins: None,
            function_places: HashMap::new(),
            positional: Vec::new(),
            arg0: "hzksh".to_owned(),
            pid: std::process::id(),
            ppid: nix::unistd::getppid().as_raw(),
            invocation_flags: String::new(),
            flow: None,
            local_frames: Vec::new(),
            script_sources: 0,
            local_options: Vec::new(),
            nesting: 0,
            loop_depth: 0,
            options: Options::default(),
            traps: crate::builtins::trap::Traps::default(),
            condition_depth: 0,
            failure_handled: false,
            substitution_status: None,
            dir_stack: Vec::new(),
            lineno: 1,
            getopts: crate::builtins::getopts::Cursor::default(),
            proc_subs: Vec::new(),
            proc_sub_pids: Vec::new(),
            fds: Default::default(),
            calls: Vec::new(),
            sources: Vec::new(),
            undo: crate::builtins::undo::Recorder::default(),
            subshell: 0,
            substitution: None,
            login: false,
            exit_warned: false,
            plugin_names: Vec::new(),
            terminal: crate::terminal::Integration {
                marks: false,
                title: false,
                links: false,
                progress: false,
                separator: false,
            },
            running_hook: false,
            completions: HashMap::new(),
            started: std::time::Instant::now(),
            random: std::cell::Cell::new(random_seed()),
        }
    }

    /// Value of a variable, including the specials (`?`, `$`, `#`, `1`...).
    /// Puts function `name` in the environment of the commands run
    /// (`export -f`). False when there is no such function.
    pub fn export_function(&mut self, name: &str) -> bool {
        let Some(body) = self.functions.get(name) else {
            return false;
        };
        let text = crate::parse::print::function(name, body);
        let definition = text.strip_prefix(name).unwrap_or(&text).trim_start();
        let var = Vars::function_var(name);
        self.vars.set(&var, definition);
        self.vars.export(&var, None);
        true
    }

    /// Defines the functions another shell exported (`BASH_FUNC_name%%`).
    pub fn import_functions(&mut self) {
        let exported: Vec<(String, String)> = self
            .vars
            .exported()
            .filter(|(name, value)| Vars::is_function_var(name) && value.starts_with("()"))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect();
        for (var, value) in exported {
            let name = &var["BASH_FUNC_".len()..var.len() - 2];
            if !crate::parse::is_valid_name(name) {
                continue;
            }
            let source = format!("{name} {value}");
            let Ok(program) = crate::parse::parse(&source, &|_: &str| None) else {
                continue;
            };
            let commands = program
                .items
                .iter()
                .flat_map(|item| &item.and_or.first.commands);
            for command in commands {
                if let crate::parse::ast::Command::Function { name, body } = command {
                    self.functions.insert(name.clone(), Arc::clone(body));
                }
            }
        }
    }

    /// Whether `var` works out `name` instead of reading the stored
    /// variable. Keep in step with `var`.
    pub fn is_computed(name: &str) -> bool {
        name.parse::<usize>().is_ok()
            || matches!(
                name,
                "?" | "$"
                    | "0"
                    | "#"
                    | "@"
                    | "*"
                    | "!"
                    | "-"
                    | "HZKSH_PID"
                    | "BASHPID"
                    | "PWD"
                    | "RANDOM"
                    | "SRANDOM"
                    | "SECONDS"
                    | "HISTCMD"
                    | "PPID"
                    | "LINENO"
                    | "EPOCHSECONDS"
                    | "EPOCHREALTIME"
                    | "HZKSH_SUBSHELL"
                    | "BASH_SUBSHELL"
                    | "FUNCNAME"
                    | "BASH_SOURCE"
                    | "BASH_LINENO"
            )
    }

    pub fn var(&self, name: &str) -> Option<String> {
        if let Ok(index) = name.parse::<usize>()
            && index > 0
        {
            return self.positional.get(index - 1).cloned();
        }
        match name {
            "?" => Some(self.last_status.to_string()),
            "$" => Some(self.pid.to_string()),
            // The process running this command, which differs from `$$`
            // in a subshell.
            "HZKSH_PID" | "BASHPID" => Some(std::process::id().to_string()),
            "0" => Some(self.arg0.clone()),
            "#" => Some(self.positional.len().to_string()),
            "@" => Some(self.positional.join(" ")),
            // `"$*"` joins with the first character of `IFS` (none when
            // `IFS` is empty, a space when it is unset).
            "*" => {
                let separator = match self.vars.get("IFS") {
                    Some(ifs) => ifs.chars().next().map(String::from).unwrap_or_default(),
                    None => " ".to_owned(),
                };
                Some(self.positional.join(&separator))
            }
            "!" => self.last_background.map(|pid| pid.to_string()),
            "-" => {
                let mut flags = self.options.flags();
                if self.job_control.is_some() {
                    flags.push('i');
                }
                flags.push_str(&self.invocation_flags);
                Some(flags)
            }
            "PWD" => Some(self.cwd.to_string_lossy().into_owned()),
            "RANDOM" => Some(self.next_random().to_string()),
            "SRANDOM" => system_random().map(|number| number.to_string()),
            "SECONDS" => Some(self.started.elapsed().as_secs().to_string()),
            // The number the next command gets in the history.
            "HISTCMD" if self.vars.get(name).is_none() => {
                let last = self
                    .history
                    .as_ref()
                    .and_then(|history| history.entries(1, None).first().map(|(n, _)| *n));
                Some((last.unwrap_or(0) + 1).to_string())
            }
            "PPID" => Some(self.ppid.to_string()),
            "LINENO" => Some(self.lineno.to_string()),
            "EPOCHSECONDS" => Some(epoch().as_secs().to_string()),
            "EPOCHREALTIME" => {
                let now = epoch();
                Some(format!("{}.{:06}", now.as_secs(), now.subsec_micros()))
            }
            "HZKSH_SUBSHELL" | "BASH_SUBSHELL" => Some(self.subshell.to_string()),
            "FUNCNAME" | "BASH_SOURCE" | "BASH_LINENO" => self
                .special_array(name)
                .and_then(|names| names.into_iter().next()),
            _ => self.vars.get(name).map(str::to_owned),
        }
    }

    /// Arrays the shell computes: `FUNCNAME` (the running functions,
    /// innermost first, then `main` in a script), `BASH_SOURCE` (the files
    /// being run, innermost first) and `BASH_LINENO` (the line each function
    /// was called from). `None` for others.
    pub fn special_array(&self, name: &str) -> Option<Vec<String>> {
        match name {
            "BASH_SOURCE" if !self.sources.is_empty() => {
                return Some(self.sources.iter().rev().cloned().collect());
            }
            "BASH_LINENO" if !self.calls.is_empty() => {
                let mut lines: Vec<String> = self
                    .calls
                    .iter()
                    .rev()
                    .map(|(_, line)| line.to_string())
                    .collect();
                lines.push("0".to_owned());
                return Some(lines);
            }
            _ => {}
        }
        if name != "FUNCNAME" || self.calls.is_empty() {
            return None;
        }
        let mut names: Vec<String> = self.calls.iter().rev().map(|(n, _)| n.clone()).collect();
        if self.job_control.is_none() {
            names.push("main".to_owned());
        }
        Some(names)
    }

    /// `RANDOM=n`: the same seed gives the same numbers.
    pub fn seed_random(&self, seed: &str) {
        let value = seed.trim().parse::<u64>().unwrap_or(0);
        self.random
            .set(value.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    }

    /// `$RANDOM`: a number from 0 to 32767 (xorshift, not for secrets).
    fn next_random(&self) -> u64 {
        let mut x = self.random.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.random.set(x);
        (x >> 33) % 32768
    }

    /// Resolves a command name to an executable using `$PATH`.
    pub fn find_executable(&mut self, name: &str) -> Option<PathBuf> {
        let path = self.vars.get("PATH").unwrap_or_default().to_owned();
        self.path_cache.lookup(name, &path, &self.cwd)
    }

    /// Changes the working directory of the shell and of the process.
    pub fn set_cwd(&mut self, target: &Path) -> Result<(), ShellError> {
        self.change_dir(target, false)
    }

    /// `cd`: with `logical`, the new path keeps symbolic links and drops
    /// `..` from the text; else it is the resolved (physical) path.
    pub fn change_dir(&mut self, target: &Path, logical: bool) -> Result<(), ShellError> {
        let absolute = match logical {
            true => lexical(&self.cwd.join(target)),
            false => self.cwd.join(target),
        };
        std::env::set_current_dir(&absolute).map_err(|error| {
            ShellError::new(
                "CD_NO_SUCH_DIR",
                format!("cd: {}: {error}", target.display()),
            )
        })?;
        // The physical path, from `absolute` itself rather than the
        // process: tests run shells in parallel threads.
        let new = match logical {
            true => absolute,
            false => absolute.canonicalize().unwrap_or(absolute),
        };
        let old = std::mem::replace(&mut self.cwd, new);
        self.vars.set("OLDPWD", &old.to_string_lossy());
        let cwd = self.cwd.to_string_lossy().into_owned();
        self.vars.export("PWD", Some(&cwd));
        if old != self.cwd {
            let new = self.cwd.clone();
            self.fire(&HookEvent::Chpwd {
                old: &old,
                new: &new,
            });
        }
        Ok(())
    }

    /// Runs every plugin hook for `event`, then the user's function for it
    /// (`hzksh_precmd`, `hzksh_preexec`, `hzksh_chpwd`); failures are
    /// printed, not fatal.
    pub fn fire(&mut self, event: &HookEvent<'_>) {
        let host = Arc::clone(&self.plugins);
        for hook in &host.registry.hooks {
            let result = host.guard(hook.owner, || hook.item.call(event, self));
            if let Err(error) = result {
                error.print();
            }
        }
        self.run_hook_function(event);
    }

    /// The `hzksh_*` function for `event`, when defined. `$?` stays what it
    /// was, so the prompt still shows the last command's status.
    fn run_hook_function(&mut self, event: &HookEvent<'_>) {
        let call = match event {
            HookEvent::Precmd => "hzksh_precmd".to_owned(),
            HookEvent::Preexec { line } => {
                format!("hzksh_preexec {}", crate::builtins::quote(line))
            }
            HookEvent::Chpwd { old, .. } => format!(
                "hzksh_chpwd {}",
                crate::builtins::quote(&old.to_string_lossy())
            ),
            _ => return,
        };
        let name = call.split(' ').next().unwrap_or_default();
        if self.running_hook || !self.functions.contains_key(name) {
            return;
        }
        self.running_hook = true;
        let status = self.last_status;
        crate::exec::run_line(self, &call);
        self.last_status = status;
        self.running_hook = false;
    }
}

impl hzksh_api::Shell for Shell {
    fn cwd(&self) -> &Path {
        &self.cwd
    }

    fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
        self.set_cwd(path)
            .map_err(|error| PluginError::new(error.code, error.message))
    }

    fn var(&self, name: &str) -> Option<String> {
        Shell::var(self, name)
    }

    fn set_var(&mut self, name: &str, value: &str, export: bool) {
        match export {
            true => self.vars.export(name, Some(value)),
            false => self.vars.set(name, value),
        }
    }

    fn unset_var(&mut self, name: &str) {
        self.vars.unset(name);
    }

    fn last_status(&self) -> i32 {
        self.last_status
    }

    fn history(&self, limit: usize) -> Vec<String> {
        self.history_numbered(limit)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect()
    }

    fn history_in(&self, dir: &Path, limit: usize) -> Vec<String> {
        self.history
            .as_ref()
            .map_or_else(Vec::new, |history| history.commands(limit, Some(dir)))
    }

    fn history_numbered(&self, limit: usize) -> Vec<(i64, String)> {
        self.history
            .as_ref()
            .map_or_else(Vec::new, |history| history.entries(limit, None))
    }

    fn history_entries(&self, limit: usize) -> Vec<hzksh_api::HistoryEntry> {
        self.history
            .as_ref()
            .map_or_else(Vec::new, |history| history.detailed(limit))
    }

    fn session(&self) -> Option<i64> {
        self.history_session
    }

    fn pick(&mut self, pick: hzksh_api::Pick) -> Option<Vec<String>> {
        crate::picker::run(pick, &self.cwd)
    }

    fn looks_secret(&self, text: &str) -> bool {
        text.lines().any(|line| self.secrets.found_in(line)) || self.secrets.found_in(text)
    }

    fn last_output(&self) -> Option<String> {
        self.capture.as_ref()?.last()
    }

    fn set_next_line(&mut self, line: &str) -> bool {
        if self.job_control.is_none() {
            return false;
        }
        self.next_line = Some(line.to_owned());
        true
    }

    fn interruptible(&mut self, body: &mut dyn FnMut(&dyn Fn() -> bool)) {
        use crate::exec::jobs;
        jobs::clear_interrupt();
        jobs::catching_interrupts(|| body(&jobs::interrupted));
    }

    fn pick_with_preview(
        &mut self,
        pick: hzksh_api::Pick,
        preview: &dyn Fn(&str) -> Vec<String>,
    ) -> Option<Vec<String>> {
        crate::picker::run_with_preview(pick, &self.cwd, preview)
    }

    fn pick_with_actions(
        &mut self,
        pick: hzksh_api::Pick,
        preview: Option<hzksh_api::PickPreview<'_>>,
        actions: &[hzksh_api::PickAction],
    ) -> Option<hzksh_api::Picked> {
        crate::picker::run_with_actions(pick, &self.cwd, preview, actions)
    }

    fn pick_removing(&mut self, pick: hzksh_api::Pick) -> (Option<Vec<String>>, Vec<String>) {
        crate::picker::run_removing(pick, &self.cwd)
    }

    fn clear_history(&mut self) -> Result<(), PluginError> {
        let Some(history) = &self.history else {
            return Ok(());
        };
        history
            .clear()
            .map_err(|message| PluginError::new("HISTORY_WRITE", message))
    }

    fn delete_history(&mut self, number: i64) -> Result<bool, PluginError> {
        let Some(history) = &self.history else {
            return Ok(false);
        };
        history
            .delete(number)
            .map_err(|message| PluginError::new("HISTORY_WRITE", message))
    }

    fn env(&self) -> Vec<(String, String)> {
        self.vars
            .exported()
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect()
    }

    fn command_names(&self) -> Vec<String> {
        if let Some(lister) = &self.command_lister {
            return lister();
        }
        let mut names: Vec<String> = self.builtins.keys().map(|k| (*k).to_owned()).collect();
        names.extend(self.aliases.keys().cloned());
        names.extend(self.functions.keys().cloned());
        names.extend(self.plugins.registry.commands.keys().cloned());
        // Scripts and `-c` have no editor index: read `$PATH` now (only
        // asked for when a command was not found).
        let path_var = self.vars.get("PATH").unwrap_or_default();
        names.extend(crate::editor::commands::scan(path_var));
        names
    }

    fn aliases(&self) -> Vec<(String, String)> {
        self.aliases
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    fn abbreviations(&self) -> Vec<(String, String)> {
        self.abbreviations
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    fn alias_owner(&self, name: &str) -> Option<String> {
        self.alias_owners.get(name).map(|owner| (*owner).to_owned())
    }

    fn icon(&self, glyph: &str) -> String {
        crate::theme::current_icons().render(glyph).into_owned()
    }

    fn run(&mut self, line: &str) -> i32 {
        crate::exec::run_line(self, line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_only_grows_a_plain_variable() {
        let mut vars = Vars::default();
        assert!(!vars.append("unset", "x"));
        assert!(vars.get_var("unset").is_none());
        vars.set("s", "ab");
        assert!(vars.append("s", "cd"));
        assert_eq!(vars.get("s"), Some("abcd"));
        vars.set("r", "1");
        vars.attributes("r").readonly = true;
        vars.set("l", "a");
        vars.attributes("l").case = Some(LetterCase::Lower);
        vars.set_element("a", "0", "x");
        vars.attributes("a").array = Some(Array::Indexed(BTreeMap::new()));
        for name in ["r", "l", "a"] {
            let before = vars.get_var(name).cloned();
            assert!(!vars.append(name, "Z"), "{name}");
            assert_eq!(vars.get_var(name).cloned(), before);
        }
        vars.set("OPTIND", "1");
        vars.optind_assigned = false;
        assert!(vars.append("OPTIND", "1"));
        assert!(vars.optind_assigned);
    }
}
