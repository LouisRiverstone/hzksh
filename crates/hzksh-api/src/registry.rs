use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;

use crate::{Completer, Hook, Key, PluginError, Segment, Shell};

/// Standard streams of a plugin command.
pub struct Io<'a> {
    pub stdin: &'a mut dyn Read,
    pub stdout: &'a mut dyn Write,
    pub stderr: &'a mut dyn Write,
    /// stdout is a terminal and `NO_COLOR` is not set: output may use color.
    pub color: bool,
}

/// A command implemented in Rust, callable like any builtin.
pub trait Command: Send + Sync {
    /// Returns the exit status.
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
    pub text: String,
    /// Byte offset of the cursor in `text`.
    pub cursor: usize,
}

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
    pub owner: &'static str,
    pub item: T,
}

/// Collects what plugins provide during [`crate::Plugin::init`].
#[derive(Default)]
pub struct Registry {
    owner: &'static str,
    pub aliases: Vec<Owned<(String, String)>>,
    pub abbreviations: Vec<Owned<(String, String)>>,
    pub commands: HashMap<String, Owned<Arc<dyn Command>>>,
    pub bindings: Vec<Owned<(Key, Arc<dyn KeyAction>)>>,
    pub segments: Vec<Owned<Arc<dyn Segment>>>,
    pub completers: HashMap<String, Owned<Arc<dyn Completer>>>,
    pub hooks: Vec<Owned<Arc<dyn Hook>>>,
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

    pub fn alias(&mut self, name: &str, value: &str) {
        let item = self.own((name.to_owned(), value.to_owned()));
        self.aliases.push(item);
    }

    /// Expanded in place when the user types a space after it.
    pub fn abbr(&mut self, name: &str, expansion: &str) {
        let item = self.own((name.to_owned(), expansion.to_owned()));
        self.abbreviations.push(item);
    }

    pub fn command(&mut self, name: &str, command: impl Command + 'static) {
        let item = self.own(Arc::new(command) as Arc<dyn Command>);
        self.commands.insert(name.to_owned(), item);
    }

    pub fn bind(&mut self, key: Key, action: impl KeyAction + 'static) {
        let item = self.own((key, Arc::new(action) as Arc<dyn KeyAction>));
        self.bindings.push(item);
    }

    pub fn segment(&mut self, segment: impl Segment + 'static) {
        let item = self.own(Arc::new(segment) as Arc<dyn Segment>);
        self.segments.push(item);
    }

    pub fn completer(&mut self, command: &str, completer: impl Completer + 'static) {
        let item = self.own(Arc::new(completer) as Arc<dyn Completer>);
        self.completers.insert(command.to_owned(), item);
    }

    pub fn hook(&mut self, hook: impl Hook + 'static) {
        let item = self.own(Arc::new(hook) as Arc<dyn Hook>);
        self.hooks.push(item);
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
    }
}
