//! What plugins register: commands, key actions, and the registry itself.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;

use crate::{Completer, Hook, Key, PluginError, Segment, Shell};

/// Standard streams of a plugin command.
pub struct Io<'a> {
    /// The command's input (a pipe, a file, or the terminal).
    pub stdin: &'a mut dyn Read,
    /// The command's output, after redirections.
    pub stdout: &'a mut dyn Write,
    /// The command's error output, after redirections.
    pub stderr: &'a mut dyn Write,
    /// stdout is a terminal and `NO_COLOR` is not set: output may use color.
    pub color: bool,
}

/// A command implemented in Rust, callable like any builtin.
pub trait Command: Send + Sync {
    /// Runs the command; `args[0]` is its name. Returns the exit status.
    /// An `Err` prints `hzksh: <message>` and sets status 1.
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError>;
}

/// The line being edited, handed to key actions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineBuffer {
    /// The whole line.
    pub text: String,
    /// Byte offset of the cursor in `text`.
    pub cursor: usize,
}

/// What the editor does after a [`KeyAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// Buffer may have changed: redraw it and keep editing.
    Redraw,
    /// Run the buffer as if Enter was pressed.
    Accept,
}

/// Action bound to a key. Runs outside the line editor, so it may take over
/// the terminal (e.g. to launch `fzf`).
pub trait KeyAction: Send + Sync {
    /// Edits `buffer` (text and cursor) and says what the editor does next.
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError>;
}

/// Item registered by a plugin, tagged with its owner so the host can turn a
/// misbehaving plugin off.
#[derive(Clone)]
pub struct Owned<T> {
    /// Name of the plugin that registered the item.
    pub owner: &'static str,
    /// The item.
    pub item: T,
}

/// A command or completer name two plugins asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// `command` or `completer`.
    pub kind: &'static str,
    /// The name asked for twice.
    pub name: String,
    /// The plugin that registered it first, and keeps it.
    pub holder: &'static str,
    /// The plugin that was refused.
    pub refused: &'static str,
}

/// Name for [`Registry::completer`] of the completer used for commands
/// without one of their own.
pub const ANY_COMMAND: &str = "*";

/// Collects what plugins provide during [`crate::Plugin::init`].
#[derive(Default)]
pub struct Registry {
    owner: &'static str,
    /// `(name, value)` aliases, see [`Registry::alias`].
    pub aliases: Vec<Owned<(String, String)>>,
    /// `(name, expansion)` abbreviations, see [`Registry::abbr`].
    pub abbreviations: Vec<Owned<(String, String)>>,
    /// Commands by name, see [`Registry::command`].
    pub commands: HashMap<String, Owned<Arc<dyn Command>>>,
    /// Key bindings, see [`Registry::bind`].
    pub bindings: Vec<Owned<(Key, Arc<dyn KeyAction>)>>,
    /// Prompt segments, see [`Registry::segment`].
    pub segments: Vec<Owned<Arc<dyn Segment>>>,
    /// Completers by command name, see [`Registry::completer`].
    pub completers: HashMap<String, Owned<Arc<dyn Completer>>>,
    /// Hooks, see [`Registry::hook`].
    pub hooks: Vec<Owned<Arc<dyn Hook>>>,
    /// `(open, close)` characters the editor types in pairs, see
    /// [`Registry::pair`].
    pub pairs: Vec<Owned<(char, char)>>,
    conflicts: Vec<Conflict>,
}

impl Registry {
    /// Called by the host before each plugin's `init`.
    pub fn set_owner(&mut self, owner: &'static str) {
        self.owner = owner;
    }

    fn own<T>(&self, item: T) -> Owned<T> {
        Owned {
            owner: self.owner,
            item,
        }
    }

    /// `alias name=value`: the first word of a command is replaced. The
    /// user's own aliases win over a plugin's.
    pub fn alias(&mut self, name: &str, value: &str) {
        let item = self.own((name.to_owned(), value.to_owned()));
        self.aliases.push(item);
    }

    /// Expanded in place when the user types a space after it.
    pub fn abbr(&mut self, name: &str, expansion: &str) {
        let item = self.own((name.to_owned(), expansion.to_owned()));
        self.abbreviations.push(item);
    }

    /// A command run inside the shell like a builtin, no process spawned.
    pub fn command(&mut self, name: &str, command: impl Command + 'static) {
        let item = self.own(Arc::new(command) as Arc<dyn Command>);
        let holder = self.commands.get(name).map(|held| held.owner);
        match holder.filter(|holder| *holder != self.owner) {
            Some(holder) => self.refuse("command", name, holder),
            None => {
                self.commands.insert(name.to_owned(), item);
            }
        }
    }

    /// Binds `key` to `action`. Bindings from the user's `.hzkshrc` win.
    pub fn bind(&mut self, key: Key, action: impl KeyAction + 'static) {
        let item = self.own((key, Arc::new(action) as Arc<dyn KeyAction>));
        self.bindings.push(item);
    }

    /// A prompt segment, shown when its name is in `[prompt] left` or
    /// `right`.
    pub fn segment(&mut self, segment: impl Segment + 'static) {
        let item = self.own(Arc::new(segment) as Arc<dyn Segment>);
        self.segments.push(item);
    }

    /// Completes the arguments of `command` (also when typed through one of
    /// its aliases). [`ANY_COMMAND`] completes commands that have no
    /// completer of their own.
    pub fn completer(&mut self, command: &str, completer: impl Completer + 'static) {
        let item = self.own(Arc::new(completer) as Arc<dyn Completer>);
        let holder = self.completers.get(command).map(|held| held.owner);
        match holder.filter(|holder| *holder != self.owner) {
            Some(holder) => self.refuse("completer", command, holder),
            None => {
                self.completers.insert(command.to_owned(), item);
            }
        }
    }

    /// Runs on every [`crate::HookEvent`].
    pub fn hook(&mut self, hook: impl Hook + 'static) {
        let item = self.own(Arc::new(hook) as Arc<dyn Hook>);
        self.hooks.push(item);
    }

    /// Typing `open` in the line editor also types `close` after the
    /// cursor; typing `close` over it moves past it, and Backspace between
    /// an empty pair deletes both.
    pub fn pair(&mut self, open: char, close: char) {
        let item = self.own((open, close));
        self.pairs.push(item);
    }

    fn refuse(&mut self, kind: &'static str, name: &str, holder: &'static str) {
        self.conflicts.push(Conflict {
            kind,
            name: name.to_owned(),
            holder,
            refused: self.owner,
        });
    }

    /// The names refused since the last call, for the host to report.
    pub fn take_conflicts(&mut self) -> Vec<Conflict> {
        std::mem::take(&mut self.conflicts)
    }

    /// Drops everything registered by `owner` (used when its `init` fails).
    pub fn remove_owner(&mut self, owner: &str) {
        self.aliases.retain(|o| o.owner != owner);
        self.abbreviations.retain(|o| o.owner != owner);
        self.commands.retain(|_, o| o.owner != owner);
        self.bindings.retain(|o| o.owner != owner);
        self.segments.retain(|o| o.owner != owner);
        self.completers.retain(|_, o| o.owner != owner);
        self.hooks.retain(|o| o.owner != owner);
        self.pairs.retain(|o| o.owner != owner);
        self.conflicts.retain(|c| c.refused != owner);
    }
}
