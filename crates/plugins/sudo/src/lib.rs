//! `sudo`: Esc Esc puts `sudo ` in front of the line (or takes it away). On
//! an empty line it brings back the last command with `sudo`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::sync::Mutex;
use std::time::{Duration, Instant};

use hzksh_api::{
    KeyAction, KeyCode, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError, Registry, Shell,
};

/// The terminal sends Esc Esc as two separate Esc keys when typed by hand:
/// the second must come this soon after the first.
const DOUBLE_PRESS: Duration = Duration::from_millis(500);

const PREFIX: &str = "sudo ";

pub struct Sudo;

impl Plugin for Sudo {
    fn name(&self) -> &'static str {
        "sudo"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let key = config.str("key", "esc").parse::<hzksh_api::Key>()?;
        let plain_esc = key.code == KeyCode::Esc && !(key.ctrl || key.alt || key.shift);
        registry.bind(
            key,
            ToggleSudo {
                double_press: plain_esc,
                last_press: Mutex::new(None),
            },
        );
        Ok(())
    }
}

struct ToggleSudo {
    /// A single Esc also dismisses things: only Esc Esc toggles.
    double_press: bool,
    last_press: Mutex<Option<Instant>>,
}

impl ToggleSudo {
    fn armed(&self) -> bool {
        if !self.double_press {
            return true;
        }
        let Ok(mut last) = self.last_press.lock() else {
            return false;
        };
        let now = Instant::now();
        let armed = last.is_some_and(|at| now.duration_since(at) <= DOUBLE_PRESS);
        *last = match armed {
            true => None,
            false => Some(now),
        };
        armed
    }
}

pub fn toggle(buffer: &mut LineBuffer, last_command: Option<String>) {
    if buffer.text.trim().is_empty() {
        let Some(last) = last_command else {
            return;
        };
        buffer.text = last;
    }
    let indent = buffer.text.len() - buffer.text.trim_start().len();
    let cursor = buffer.cursor.max(indent);
    if buffer.text[indent..].starts_with(PREFIX) {
        buffer.text.replace_range(indent..indent + PREFIX.len(), "");
        buffer.cursor = cursor.saturating_sub(PREFIX.len()).max(indent);
        return;
    }
    buffer.text.insert_str(indent, PREFIX);
    buffer.cursor = match buffer.cursor == 0 && indent == 0 {
        true => buffer.text.len(),
        false => cursor + PREFIX.len(),
    };
}

impl KeyAction for ToggleSudo {
    fn act(
        &self,
        buffer: &mut LineBuffer,
        shell: &mut dyn Shell,
    ) -> Result<KeyOutcome, PluginError> {
        if !self.armed() {
            return Ok(KeyOutcome::Redraw);
        }
        let last = || shell.history(1).into_iter().next();
        let last = match buffer.text.trim().is_empty() {
            true => last(),
            false => None,
        };
        toggle(buffer, last);
        Ok(KeyOutcome::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, cursor: usize) -> LineBuffer {
        LineBuffer {
            text: text.into(),
            cursor,
        }
    }

    #[test]
    fn adds_and_removes_the_prefix() {
        let mut buffer = line("apt update", 10);
        toggle(&mut buffer, None);
        assert_eq!(buffer, line("sudo apt update", 15));
        toggle(&mut buffer, None);
        assert_eq!(buffer, line("apt update", 10));
    }

    #[test]
    fn empty_line_takes_the_last_command() {
        let mut buffer = line("", 0);
        toggle(&mut buffer, Some("make install".into()));
        assert_eq!(buffer, line("sudo make install", 17));
        let mut nothing = line("", 0);
        toggle(&mut nothing, None);
        assert_eq!(nothing, line("", 0));
    }
}
