//! `command-not-found`: suggests the package that provides an unknown
//! command, through the distribution's helper (Debian/Ubuntu).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::Path;
use std::process::Command as Process;

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

const HANDLER: &str = "command_not_found_handler";
const HELPERS: [&str; 2] = [
    "/usr/lib/command-not-found",
    "/usr/share/command-not-found/command-not-found",
];

pub struct CommandNotFound;

impl Plugin for CommandNotFound {
    fn name(&self) -> &'static str {
        "command-not-found"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        let Some(helper) = HELPERS.iter().find(|h| Path::new(h).exists()) else {
            return Ok(());
        };
        registry.command(HANDLER, Suggest(helper));
        Ok(())
    }
}

struct Suggest(&'static str);

impl Command for Suggest {
    fn run(&self, args: &[String], io: &mut Io<'_>, _: &mut dyn Shell) -> Result<i32, PluginError> {
        let Some(name) = args.get(1) else {
            return Ok(127);
        };
        let output = Process::new(self.0).arg("--").arg(name).output();
        let text = match output {
            Ok(out) => String::from_utf8_lossy(&out.stderr).into_owned(),
            Err(_) => String::new(),
        };
        let text = match text.trim().is_empty() {
            true => format!("hzksh: command not found: {name}\n"),
            false => text,
        };
        io.stderr
            .write_all(text.as_bytes())
            .map_err(PluginError::from)?;
        Ok(127)
    }
}
