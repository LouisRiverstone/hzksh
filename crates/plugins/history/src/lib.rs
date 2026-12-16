//! `history [n]`: prints the last `n` commands (default 50), oldest first.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Command, Io, Plugin, PluginConfig, PluginError, Registry, Shell};

/// `history [n]`: the last `n` commands (default 50), oldest first.
pub struct History;

impl Plugin for History {
    fn name(&self) -> &'static str {
        "history"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        registry.command("history", PrintHistory);
        Ok(())
    }
}

struct PrintHistory;

impl Command for PrintHistory {
    fn run(
        &self,
        args: &[String],
        io: &mut Io<'_>,
        shell: &mut dyn Shell,
    ) -> Result<i32, PluginError> {
        let limit = match args.get(1) {
            Some(n) => match n.parse::<usize>() {
                Ok(n) => n,
                Err(_) => {
                    writeln!(io.stderr, "history: not a number: {n}").map_err(PluginError::from)?;
                    return Ok(2);
                }
            },
            None => 50,
        };
        let entries = shell.history(limit);
        for (i, entry) in entries.iter().rev().enumerate() {
            let number = format!("{:>5}", i + 1);
            let number = match io.color {
                true => format!("\x1b[38;5;244m{number}\x1b[0m"),
                false => number,
            };
            writeln!(io.stdout, "{number}  {entry}").map_err(PluginError::from)?;
        }
        Ok(0)
    }
}
