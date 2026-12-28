//! Feedback for long commands (`hzksh update`, `hzksh rebuild`): each step
//! that is really happening shows a spinner, then `✓` or `✗` when it ends.

use std::io::{IsTerminal, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::config::Config;

/// `[ui] motion = false` turns animations off.
pub fn motion_enabled(config: &Config) -> bool {
    !screen_reader(config)
        && !crate::ai_sessions::inside_tool()
        && config
            .section("ui")
            .and_then(|ui| ui.get("motion"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(true)
}

/// `[ui] screen_reader`; unset, on when the desktop says assistive
/// technology is running (`ACCESSIBILITY_ENABLED=1`). The prompt then
/// takes one line, read left to right, without icons or motion.
pub fn screen_reader(config: &Config) -> bool {
    let set = config
        .section("ui")
        .and_then(|ui| ui.get("screen_reader"))
        .and_then(toml::Value::as_bool);
    set.unwrap_or_else(|| std::env::var("ACCESSIBILITY_ENABLED").is_ok_and(|value| value == "1"))
}

/// A spinner frame every 80 ms: a continuous turn, the one motion that
/// stays linear.
const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FRAME: Duration = Duration::from_millis(80);

/// How steps are shown on stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Steps {
    color: bool,
    motion: bool,
}

/// Live detail of a running step, e.g. the crate being compiled.
#[derive(Clone, Default)]
pub struct Detail(Arc<Mutex<String>>);

impl Detail {
    pub fn set(&self, text: &str) {
        if let Ok(mut detail) = self.0.lock() {
            text.clone_into(&mut detail);
        }
    }

    fn get(&self) -> String {
        self.0.lock().map(|d| d.clone()).unwrap_or_default()
    }
}

/// `✓ label` in color with the user's icons, or plain.
pub fn done_line(label: &str, ok: bool, color: bool) -> String {
    use hzksh_api::icons::{MSG_FAIL, MSG_OK};
    let icons = crate::theme::current_icons();
    let mark = |glyph: &str, plain: &'static str| {
        let drawn = icons.render(glyph).into_owned();
        if drawn.is_empty() {
            plain.to_owned()
        } else {
            drawn
        }
    };
    match (ok, color) {
        (true, true) => format!("\x1b[32m{}\x1b[0m {label}", mark(MSG_OK, "✓")),
        (false, true) => format!("\x1b[31m{}\x1b[0m {label}", mark(MSG_FAIL, "✗")),
        (true, false) => format!("✓ {label}"),
        (false, false) => format!("✗ {label}"),
    }
}

impl Steps {
    /// For stderr: color on a terminal without `NO_COLOR`, motion when the
    /// config allows it too.
    pub fn for_stderr(config: &Config) -> Steps {
        let color = std::io::stderr().is_terminal() && crate::error::no_color_unset();
        Steps {
            color,
            motion: color && motion_enabled(config),
        }
    }

    /// Runs `work` as the step `label`. The line ends as `✓ label` or
    /// `✗ label`; without motion only that final line is printed.
    pub fn run<T, E>(
        &self,
        label: &str,
        work: impl FnOnce(&Detail) -> Result<T, E>,
    ) -> Result<T, E> {
        let detail = Detail::default();
        let stop = Arc::new(AtomicBool::new(false));
        let spinner = self.motion.then(|| {
            let (stop, detail, label) = (Arc::clone(&stop), detail.clone(), label.to_owned());
            std::thread::spawn(move || {
                let mut stderr = std::io::stderr();
                for frame in FRAMES.iter().cycle() {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let extra = detail.get();
                    let extra = match extra.is_empty() {
                        true => String::new(),
                        false => format!(" \x1b[38;5;244m{extra}\x1b[0m"),
                    };
                    let _ = write!(
                        stderr,
                        "\r\x1b[2K\x1b[38;5;244m{frame}\x1b[0m {label}{extra}"
                    );
                    let _ = stderr.flush();
                    std::thread::sleep(FRAME);
                }
            })
        });
        let result = work(&detail);
        stop.store(true, Ordering::Relaxed);
        if let Some(spinner) = spinner {
            let _ = spinner.join();
            eprint!("\r\x1b[2K");
        }
        eprintln!("{}", done_line(label, result.is_ok(), self.color));
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_lines_and_config() {
        assert_eq!(done_line("downloading", true, false), "✓ downloading");
        let mark = crate::theme::current_icons()
            .render(hzksh_api::icons::MSG_FAIL)
            .into_owned();
        assert_eq!(
            done_line("downloading", false, true),
            format!("\x1b[31m{mark}\x1b[0m downloading")
        );
        assert!(motion_enabled(&Config::default()));
        let off = Config::parse("[ui]\nmotion = false\n").unwrap();
        assert!(!motion_enabled(&off));
        let steps = Steps {
            color: false,
            motion: false,
        };
        let ok: Result<u8, ()> = steps.run("x", |detail| {
            detail.set("y");
            Ok(1)
        });
        assert_eq!(ok, Ok(1));
    }
}
