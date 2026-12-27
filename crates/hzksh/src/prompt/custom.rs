//! Segments made in config.toml, without writing Rust:
//! `[segments.custom.<name>]` runs a command (or a shell function) and
//! shows its first line. Also `histcmd`, the number the next command gets
//! in the history.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use toml::Value;

use crate::config::Config;

/// The plugin name custom segments run under.
pub const OWNER: &str = "custom";

/// How long a command may run before its segment is left out.
const TIMEOUT: Duration = Duration::from_secs(2);

/// The keys a `[segments.custom.<name>]` table accepts.
pub const KEYS: [&str; 8] = [
    "command",
    "when_file",
    "when_var",
    "on_command",
    "cache",
    "color",
    "icon",
    "bold",
];

/// One `[segments.custom.<name>]`.
#[derive(Debug)]
pub struct Custom {
    name: &'static str,
    command: String,
    when_file: Vec<String>,
    when_var: Vec<String>,
    on_command: &'static [&'static str],
    cache: Duration,
    color: u8,
    icon: Option<String>,
    bold: bool,
    /// The definition of the shell function the command calls, if it calls
    /// one: the command runs in a new shell that would not know it.
    function: RwLock<String>,
    /// Output by directory, with when it was made.
    cached: Mutex<HashMap<PathBuf, (Instant, Option<String>)>>,
}

fn texts(table: &toml::Table, key: &str) -> Vec<String> {
    match table.get(key) {
        Some(Value::String(one)) => vec![one.clone()],
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Text that lives as long as the shell: segment names are `&'static`.
/// Made once per config load, so the leak stays small.
fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

impl Custom {
    fn from_table(name: &str, table: &toml::Table) -> Option<Custom> {
        let command = table.get("command")?.as_str()?.trim().to_owned();
        if command.is_empty() {
            return None;
        }
        let on_command: Vec<&'static str> =
            texts(table, "on_command").into_iter().map(leak).collect();
        // An exact color goes in `[colors.segments]`, like any segment's.
        let color = table
            .get("color")
            .and_then(Value::as_integer)
            .and_then(|color| u8::try_from(color).ok())
            .unwrap_or(6);
        Some(Custom {
            name: leak(name.to_owned()),
            command,
            when_file: texts(table, "when_file"),
            when_var: texts(table, "when_var"),
            on_command: Box::leak(on_command.into_boxed_slice()),
            cache: Duration::from_secs(
                table
                    .get("cache")
                    .and_then(Value::as_integer)
                    .and_then(|secs| u64::try_from(secs).ok())
                    .unwrap_or(0),
            ),
            color,
            icon: table.get("icon").and_then(Value::as_str).map(str::to_owned),
            bold: table.get("bold").and_then(Value::as_bool).unwrap_or(false),
            function: RwLock::default(),
            cached: Mutex::default(),
        })
    }

    /// The first word of the command: a function name when it is one.
    pub fn first_word(&self) -> &str {
        self.command.split_whitespace().next().unwrap_or_default()
    }

    /// Sets the function definition the command needs (empty for none).
    pub fn set_function(&self, definition: String) {
        if let Ok(mut function) = self.function.write() {
            *function = definition;
        }
    }

    fn cached(&self, cwd: &Path) -> Option<Option<String>> {
        let cached = self.cached.lock().ok()?;
        let (made, out) = cached.get(cwd)?;
        (made.elapsed() < self.cache).then(|| out.clone())
    }

    fn run(&self, ctx: &PromptCtx<'_>, cwd: &Path) -> Option<String> {
        let function = self.function.read().map(|f| f.clone()).unwrap_or_default();
        let script = match function.is_empty() {
            true => self.command.clone(),
            false => format!("{function}\n{}", self.command),
        };
        let binary = crate::builtins::current_binary().ok()?;
        let mut command = Command::new(binary);
        command
            .args(["-c", &script])
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        for name in ["PATH", "HOME"] {
            if let Some(value) = (ctx.env)(name) {
                command.env(name, value);
            }
        }
        let (_, output) = crate::procs::output_in_group(command, TIMEOUT)?;
        let text = String::from_utf8_lossy(&output);
        let line = text.lines().next().unwrap_or_default().trim();
        (!line.is_empty()).then(|| line.to_owned())
    }
}

impl Segment for Custom {
    fn name(&self) -> &'static str {
        self.name
    }

    fn side(&self) -> Side {
        Side::Right
    }

    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        let file = self.when_file.is_empty()
            || self
                .when_file
                .iter()
                .any(|name| ctx.dir.find_up(name).is_some());
        let var = self.when_var.is_empty()
            || self
                .when_var
                .iter()
                .any(|name| (ctx.env)(name).is_some_and(|value| !value.is_empty()));
        file && var
    }

    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(cwd) = ctx.dir.cwd() else {
            return Ok(None);
        };
        let text = match self.cached(cwd) {
            Some(text) => text,
            None => {
                let text = self.run(ctx, cwd);
                if let Ok(mut cached) = self.cached.lock() {
                    cached.insert(cwd.to_owned(), (Instant::now(), text.clone()));
                }
                text
            }
        };
        Ok(text.map(|text| {
            let mut out = SegmentOut::new(text, self.color);
            out.bold = self.bold;
            match &self.icon {
                Some(icon) => out.icon(icon),
                None => out,
            }
        }))
    }

    fn show_on_command(&self) -> &'static [&'static str] {
        self.on_command
    }
}

/// The custom segments of `config`, in name order.
pub fn from_config(config: &Config) -> Vec<Arc<Custom>> {
    let Some(tables) = config
        .section("segments")
        .and_then(|segments| segments.get("custom"))
        .and_then(Value::as_table)
    else {
        return Vec::new();
    };
    let mut names: Vec<&String> = tables.keys().collect();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(|name| Custom::from_table(name, tables[name].as_table()?))
        .map(Arc::new)
        .collect()
}

/// `histcmd`: the number the next command gets in the history, as in
/// `$HISTCMD`.
pub struct HistNumber;

impl Segment for HistNumber {
    fn name(&self) -> &'static str {
        "histcmd"
    }

    fn side(&self) -> Side {
        Side::Left
    }

    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        (ctx.env)("HISTCMD").is_some()
    }

    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok((ctx.env)("HISTCMD").map(|number| SegmentOut::new(format!("#{number}"), 244)))
    }
}

/// `profile`: the environment profile on (`profile use`, `[profiles]
/// dirs`), from `$HZKSH_PROFILE`.
pub struct ProfileName;

impl Segment for ProfileName {
    fn name(&self) -> &'static str {
        "profile"
    }

    fn side(&self) -> Side {
        Side::Right
    }

    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        (ctx.env)(crate::profiles::VAR).is_some_and(|name| !name.is_empty())
    }

    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok((ctx.env)(crate::profiles::VAR)
            .filter(|name| !name.is_empty())
            .map(|name| SegmentOut::new(name, 172).icon("\u{25c6}")))
    }
}

/// `present`: a small mark while presentation mode is on, put first on the
/// left by the shell.
pub struct PresentMark;

impl Segment for PresentMark {
    fn name(&self) -> &'static str {
        "present"
    }

    fn side(&self) -> Side {
        Side::Left
    }

    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        crate::present::on()
    }

    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(crate::present::on().then(|| SegmentOut::new("present", 244).icon("\u{25cf}")))
    }
}

/// `timer`: the time left on the nearest `timer`, from `$HZKSH_TIMER`.
pub struct TimerLeft;

/// What is left until `due` (Unix seconds), whole seconds; `None` once due.
pub fn time_left(due: &str, now: std::time::SystemTime) -> Option<Duration> {
    let due = std::time::UNIX_EPOCH + Duration::from_secs(due.parse().ok()?);
    due.duration_since(now)
        .ok()
        .filter(|left| !left.is_zero())
        .map(|left| Duration::from_secs(left.as_secs()))
}

impl Segment for TimerLeft {
    fn name(&self) -> &'static str {
        "timer"
    }

    fn side(&self) -> Side {
        Side::Right
    }

    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        (ctx.env)(crate::builtins::later::TIMER_VAR)
            .is_some_and(|due| time_left(&due, std::time::SystemTime::now()).is_some())
    }

    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let left = (ctx.env)(crate::builtins::later::TIMER_VAR)
            .and_then(|due| time_left(&due, std::time::SystemTime::now()));
        Ok(left.map(|left| {
            SegmentOut::new(hzksh_seg_duration::format_duration(left), 179).icon("\u{23f2}")
        }))
    }
}

/// `pomodoro`: the running pomodoro's phase and the time left in it, from
/// `$HZKSH_POMODORO`.
pub struct PomodoroPhase;

fn pomodoro_text(ctx: &PromptCtx<'_>) -> Option<String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    crate::builtins::pomodoro::segment_text(
        &(ctx.env)(crate::builtins::pomodoro::POMODORO_VAR)?,
        now,
    )
}

impl Segment for PomodoroPhase {
    fn name(&self) -> &'static str {
        "pomodoro"
    }

    fn side(&self) -> Side {
        Side::Right
    }

    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        (ctx.env)(crate::builtins::pomodoro::POMODORO_VAR).is_some()
    }

    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(pomodoro_text(ctx).map(|text| SegmentOut::new(text, 167).icon("\u{25d4}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timer_segment_counts_down_to_the_end() {
        let now = std::time::UNIX_EPOCH + Duration::from_secs(1_000);
        assert_eq!(time_left("1090", now), Some(Duration::from_secs(90)));
        assert_eq!(time_left("1000", now), None);
        assert_eq!(time_left("900", now), None);
        assert_eq!(time_left("soon", now), None);
    }

    #[test]
    fn a_table_becomes_a_segment_with_its_settings() {
        let config = Config::parse(
            "[segments.custom.weather]\ncommand = \"echo sun\"\nwhen_file = \"Cargo.toml\"\n\
             on_command = [\"curl\"]\ncache = 60\ncolor = 3\nicon = \"*\"\n\
             [segments.custom.empty]\ncommand = \"\"\n",
        )
        .unwrap();
        let customs = from_config(&config);
        assert_eq!(customs.len(), 1, "a segment without a command is left out");
        let weather = &customs[0];
        assert_eq!(weather.name(), "weather");
        assert_eq!(weather.show_on_command(), ["curl"]);
        assert_eq!(weather.cache, Duration::from_secs(60));
        assert_eq!(weather.when_file, ["Cargo.toml"]);
        assert_eq!(weather.first_word(), "echo");
    }
}
