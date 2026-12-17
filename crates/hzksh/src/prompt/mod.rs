//! Lean two-line prompt. Segments render in parallel; those
//! that miss the time budget show their last value dimmed and the prompt is
//! repainted in place when they finish (async git status).

pub mod dir;
pub mod style;
pub mod versions;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hzksh_api::{DirCtx, Owned, PromptCtx, Segment, SegmentOut, VersionCache};
use reedline::{Prompt, PromptEditMode, PromptHistorySearch, PromptViMode, RepaintSignal};

use crate::plugin_host::PluginHost;
use crate::shell::Shell;
use dir::{DirColors, DirIndex, render_dir};

use crate::theme::{IconMode, Icons, Paint, SegmentColors, Theme};
pub use style::Design;
use style::{Part, Side};
use unicode_width::UnicodeWidthStr;
use versions::DiskVersionCache;

/// How long the prompt waits for slow segments before drawing.
const BUDGET: Duration = Duration::from_millis(20);

#[derive(Debug, Clone)]
pub struct PromptConfig {
    pub design: Design,
    /// Background of `solid` blocks.
    pub background: Paint,
    pub add_newline: bool,
    pub transient: bool,
    pub left: Vec<String>,
    pub right: Vec<String>,
    pub char_ok: String,
    pub char_err: String,
    /// Prompt char in vi normal and visual mode.
    pub char_vi_normal: String,
    pub char_vi_visual: String,
    pub ok: Paint,
    pub error: Paint,
    pub muted: Paint,
    pub dir: DirColors,
    pub icons: IconMode,
    /// The icons with the user's overrides.
    pub glyphs: Icons,
    pub segment_colors: SegmentColors,
}

fn list(table: Option<&toml::Table>, key: &str, default: &[&str]) -> Vec<String> {
    table
        .and_then(|t| t.get(key))
        .and_then(toml::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_else(|| default.iter().map(|s| (*s).to_owned()).collect())
}

impl PromptConfig {
    pub fn from_config(config: &crate::config::Config) -> Self {
        let prompt = config.section("prompt");
        let flag = |key: &str, default: bool| {
            prompt
                .and_then(|t| t.get(key))
                .and_then(toml::Value::as_bool)
                .unwrap_or(default)
        };
        let text = |key: &str, default: &str| {
            prompt
                .and_then(|t| t.get(key))
                .and_then(toml::Value::as_str)
                .unwrap_or(default)
                .to_owned()
        };
        let theme = Theme::from_config(config);
        let icons = IconMode::from_config(config);
        // ASCII mode swaps the default prompt chars for ASCII ones.
        let ascii = icons == IconMode::Ascii;
        let char_default = |nerd: &'static str, plain: &'static str| match ascii {
            true => plain,
            false => nerd,
        };
        Self {
            design: Design::from_table(prompt),
            background: theme.prompt_bg,
            add_newline: flag("add_newline", true),
            transient: flag("transient", true),
            left: list(prompt, "left", &["context", "dir", "git"]),
            right: list(
                prompt,
                "right",
                &[
                    "status",
                    "duration",
                    "jobs",
                    "node",
                    "ts",
                    "bun",
                    "rust",
                    "go",
                    "php",
                    "python",
                    "java",
                    "dotnet",
                    "ruby",
                    "lua",
                    "perl",
                    "scala",
                    "haskell",
                    "flutter",
                    "laravel",
                    "aws",
                    "kube",
                    "gcloud",
                    "azure",
                    "aws_eb",
                    "google_app_cred",
                    "terraform",
                    "nix_shell",
                    "toolbox",
                    "direnv",
                    "vpn_ip",
                    "proxy",
                    "vim_shell",
                    "mc",
                    "ranger",
                    "nnn",
                    "lf",
                    "yazi",
                    "xplr",
                    "chezmoi",
                    "todo",
                    "timewarrior",
                    "per_directory_history",
                    "time",
                ],
            ),
            char_ok: text("char_ok", char_default("❯", ">")),
            char_err: text("char_err", char_default("❯", ">")),
            char_vi_normal: text("char_vi_normal", char_default("❮", "<")),
            char_vi_visual: text("char_vi_visual", "V"),
            ok: theme.ok,
            error: theme.error,
            muted: theme.muted,
            dir: DirColors {
                normal: theme.dir,
                anchor: theme.dir_anchor,
                short: theme.dir_short,
            },
            icons,
            glyphs: Icons::from_config(config),
            segment_colors: SegmentColors::from_config(config),
        }
    }
}

/// One slot of a rendered line.
#[derive(Debug, Clone)]
enum Slot {
    Fixed {
        text: String,
        color: Paint,
    },
    Segment {
        /// The segment's name, for its theme color.
        name: &'static str,
        out: Option<SegmentOut>,
        /// Still the value from the last prompt in this directory.
        stale: bool,
        /// The value is from another directory: only its width is drawn, so
        /// the line does not jump when the real value arrives.
        placeholder: bool,
        /// Shown only while one of these commands is typed; empty: always.
        on_command: &'static [&'static str],
    },
}

/// Command names in the line being typed, written by the highlighter at
/// each keystroke and read when the prompt repaints.
pub type TypedCommands = Arc<std::sync::RwLock<Vec<String>>>;

#[derive(Debug, Default)]
struct State {
    generation: u64,
    left: Vec<Slot>,
    right: Vec<Slot>,
    ok: bool,
    pending: usize,
    /// The prompt was drawn: later results must request a repaint.
    drawn: bool,
}

fn paint(name: &str, out: &SegmentOut, stale: bool, look: &Look) -> Part {
    let color = match stale {
        true => look.muted,
        false => look.colors.paint(name, out.color),
    };
    let weight = if out.bold { "1;" } else { "" };
    let icon = out
        .icon
        .as_deref()
        .and_then(|icon| look.icons.icon(icon))
        .map(|i| format!("{i} "))
        .unwrap_or_default();
    let plain = format!("{icon}{}", look.icons.render(&out.text));
    Part {
        styled: format!("\x1b[{weight}{}m{plain}\x1b[0m", color.sgr()),
        plain,
        color,
        bold: out.bold,
    }
}

/// How segments are drawn: the color of stale ones and the icons allowed.
struct Look {
    muted: Paint,
    icons: Icons,
    colors: SegmentColors,
}

/// Room for `part`, drawn as spaces: the skeleton of a segment still
/// being measured.
fn blank(part: &Part) -> Part {
    let spaces = " ".repeat(UnicodeWidthStr::width(part.plain.as_str()));
    Part {
        styled: spaces.clone(),
        plain: spaces,
        color: part.color,
        bold: false,
    }
}

/// The slots to draw: those with a value, and on-command ones only while
/// one of their commands is typed.
fn parts(slots: &[Slot], look: &Look, typed: &[String]) -> Vec<Part> {
    slots
        .iter()
        .filter_map(|slot| match slot {
            Slot::Fixed { text, color } => Some(Part {
                styled: text.clone(),
                plain: style::strip_ansi(text),
                color: *color,
                bold: false,
            }),
            Slot::Segment {
                name,
                out: Some(out),
                stale,
                placeholder,
                on_command,
            } if on_command.is_empty()
                || typed.iter().any(|c| on_command.contains(&c.as_str())) =>
            {
                let part = paint(name, out, *stale, look);
                match *placeholder && *stale {
                    true => Some(blank(&part)),
                    false => Some(part),
                }
            }
            Slot::Segment { .. } => None,
        })
        .filter(|part| !part.plain.is_empty())
        .collect()
}

type Shared = Arc<(Mutex<State>, Condvar)>;

/// Each segment's last value, per directory and anywhere.
#[derive(Debug, Default)]
struct LastValues {
    by_dir: HashMap<(String, PathBuf), SegmentOut>,
    by_name: HashMap<String, SegmentOut>,
}

impl LastValues {
    fn insert(&mut self, name: String, dir: PathBuf, out: SegmentOut) {
        self.by_name.insert(name.clone(), out.clone());
        self.by_dir.insert((name, dir), out);
    }

    /// The value to show until the segment answers, and whether it is only
    /// a placeholder (it came from another directory).
    fn lookup(&self, name: &str, dir: &Path) -> (Option<SegmentOut>, bool) {
        if let Some(out) = self.by_dir.get(&(name.to_owned(), dir.to_owned())) {
            return (Some(out.clone()), false);
        }
        match self.by_name.get(name) {
            Some(out) => (Some(out.clone()), true),
            None => (None, false),
        }
    }
}

pub struct PromptEngine {
    pub config: PromptConfig,
    dirs: DirIndex,
    versions: Arc<DiskVersionCache>,
    shared: Shared,
    generation: AtomicU64,
    /// Last value of each segment per directory, shown dimmed while a new
    /// one is computed.
    last_values: Arc<Mutex<LastValues>>,
    repaint: Option<RepaintSignal>,
    typed: TypedCommands,
}

/// Everything a segment thread needs, owned.
struct Job {
    host: Arc<PluginHost>,
    segment: Owned<Arc<dyn Segment>>,
    dir: Arc<DirCtx>,
    env: Arc<HashMap<String, String>>,
    versions: Arc<DiskVersionCache>,
    status: i32,
    duration: Option<Duration>,
    jobs: usize,
}

impl Job {
    fn with_ctx<T>(&self, run: impl FnOnce(&PromptCtx<'_>) -> T) -> T {
        let env = |name: &str| self.env.get(name).cloned();
        let ctx = PromptCtx {
            dir: &self.dir,
            env: &env,
            last_status: self.status,
            last_duration: self.duration,
            jobs: self.jobs,
            versions: self.versions.as_ref() as &dyn VersionCache,
        };
        run(&ctx)
    }

    fn applies(&self) -> bool {
        let segment = &self.segment;
        self.with_ctx(|ctx| {
            self.host
                .guard(segment.owner, || Ok(segment.item.applies(ctx)))
                .unwrap_or(false)
        })
    }

    fn render(&self) -> Option<SegmentOut> {
        let segment = &self.segment;
        self.with_ctx(|ctx| {
            self.host
                .guard(segment.owner, || segment.item.render(ctx))
                .ok()
                .flatten()
        })
    }
}

impl PromptEngine {
    /// The directory text with an icon for where it is (home, the root of a
    /// git repository, `/`) and a lock when it cannot be written to.
    fn dir_icons(&self, cwd: &Path, home: Option<&Path>, dir: &DirCtx, text: String) -> String {
        use hzksh_api::icons::{DIR_HOME, DIR_LOCKED, DIR_REPO, DIR_ROOT};
        let place = match () {
            _ if Some(cwd) == home => Some(DIR_HOME),
            _ if cwd == Path::new("/") => Some(DIR_ROOT),
            _ if dir.has_in_cwd(".git") => Some(DIR_REPO),
            _ => None,
        };
        let color = self.config.dir.normal.sgr();
        let draw = |glyph: &str| {
            let drawn = self.config.glyphs.render(glyph);
            (!drawn.is_empty()).then(|| format!("\x1b[{color}m{drawn}\x1b[0m"))
        };
        let mut out = String::new();
        if let Some(icon) = place.and_then(draw) {
            out.push_str(&icon);
            out.push(' ');
        }
        out.push_str(&text);
        let writable = nix::unistd::access(cwd, nix::unistd::AccessFlags::W_OK).is_ok();
        if let Some(lock) = (!writable).then(|| draw(DIR_LOCKED)).flatten() {
            out.push(' ');
            out.push_str(&lock);
        }
        out
    }

    pub fn new(config: PromptConfig, cache_file: Option<PathBuf>) -> Self {
        Self {
            config,
            dirs: DirIndex::default(),
            versions: Arc::new(DiskVersionCache::open(cache_file)),
            shared: Arc::new((Mutex::new(State::default()), Condvar::new())),
            generation: AtomicU64::new(0),
            last_values: Arc::default(),
            repaint: None,
            typed: TypedCommands::default(),
        }
    }

    pub fn set_repaint(&mut self, signal: RepaintSignal) {
        self.repaint = Some(signal);
    }

    /// Computes the next prompt. Returns once every segment is done or the
    /// budget ran out; late segments repaint the prompt when ready.
    pub fn render(&mut self, shell: &Shell, width: usize) -> LeanPrompt {
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let home = shell.var("HOME").map(PathBuf::from);
        let dir = Arc::new(self.dirs.build(&shell.cwd, home.as_deref()));
        let env: Arc<HashMap<String, String>> = Arc::new(
            shell
                .vars
                .iter()
                .map(|(name, var)| (name.clone(), var.value.clone()))
                .collect(),
        );
        let segments: HashMap<&str, &Owned<Arc<dyn Segment>>> = shell
            .plugins
            .registry
            .segments
            .iter()
            .filter(|s| !shell.plugins.is_disabled(s.owner))
            .map(|s| (s.item.name(), s))
            .collect();
        let make_job = |segment: &Owned<Arc<dyn Segment>>| Job {
            host: Arc::clone(&shell.plugins),
            segment: segment.clone(),
            dir: Arc::clone(&dir),
            env: Arc::clone(&env),
            versions: Arc::clone(&self.versions),
            status: shell.last_status,
            duration: shell.last_duration,
            jobs: shell.jobs.jobs.len(),
        };

        let mut jobs: Vec<(bool, usize, Job)> = Vec::new();
        let mut layout = |names: &[String], is_left: bool| -> Vec<Slot> {
            let mut slots = Vec::new();
            for name in names {
                if name == "dir" {
                    let text = render_dir(&shell.cwd, home.as_deref(), width / 2, &self.config.dir);
                    let text = self.dir_icons(&shell.cwd, home.as_deref(), &dir, text);
                    slots.push(Slot::Fixed {
                        text,
                        color: self.config.dir.normal,
                    });
                    continue;
                }
                let Some(segment) = segments.get(name.as_str()) else {
                    continue;
                };
                let job = make_job(segment);
                if !job.applies() {
                    continue;
                }
                let (stale, placeholder) = self
                    .last_values
                    .lock()
                    .map(|values| values.lookup(name, &shell.cwd))
                    .unwrap_or_default();
                jobs.push((is_left, slots.len(), job));
                slots.push(Slot::Segment {
                    name: segment.item.name(),
                    out: stale,
                    stale: true,
                    placeholder,
                    on_command: segment.item.show_on_command(),
                });
            }
            slots
        };
        let left = layout(&self.config.left, true);
        let right = layout(&self.config.right, false);

        {
            let (lock, _) = &*self.shared;
            if let Ok(mut state) = lock.lock() {
                *state = State {
                    generation,
                    left,
                    right,
                    ok: shell.last_status == 0,
                    pending: jobs.len(),
                    drawn: false,
                };
            }
        }
        for (is_left, index, job) in jobs {
            self.spawn(generation, is_left, index, job, shell.cwd.clone());
        }
        self.wait();
        LeanPrompt {
            shared: Arc::clone(&self.shared),
            config: self.config.clone(),
            typed: Arc::clone(&self.typed),
            width,
        }
    }

    fn spawn(&self, generation: u64, is_left: bool, index: usize, job: Job, cwd: PathBuf) {
        let shared = Arc::clone(&self.shared);
        let last_values = Arc::clone(&self.last_values);
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let out = job.render();
            let name = job.segment.item.name().to_owned();
            if let (Some(out), Ok(mut values)) = (&out, last_values.lock()) {
                values.insert(name, cwd, out.clone());
            }
            let (lock, ready) = &*shared;
            let Ok(mut state) = lock.lock() else {
                return;
            };
            if state.generation != generation {
                return;
            }
            let slots = if is_left {
                &mut state.left
            } else {
                &mut state.right
            };
            if let Some(Slot::Segment {
                out: value,
                stale,
                placeholder,
                ..
            }) = slots.get_mut(index)
            {
                *value = out;
                *stale = false;
                *placeholder = false;
            }
            state.pending = state.pending.saturating_sub(1);
            if state.drawn
                && let Some(signal) = &repaint
            {
                signal.request_repaint();
            }
            ready.notify_all();
        });
    }

    /// Blocks until all segments are in or the budget is spent.
    fn wait(&self) {
        let deadline = Instant::now() + BUDGET;
        let (lock, ready) = &*self.shared;
        let Ok(mut state) = lock.lock() else {
            return;
        };
        while state.pending > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            let Ok((next, _)) = ready.wait_timeout(state, left) else {
                return;
            };
            state = next;
        }
        state.drawn = true;
    }

    /// Shares the list the highlighter fills with the commands being typed.
    pub fn set_typed_commands(&mut self, typed: TypedCommands) {
        self.typed = typed;
    }

    pub fn transient(&self) -> TransientPrompt {
        TransientPrompt {
            shared: Arc::clone(&self.shared),
            config: self.config.clone(),
        }
    }
}

/// Everything left of the prompt char. Two lines: the segments, then
/// `line2_prefix`; with `fill` the right side joins the first line here,
/// with the gap filled. One line: the segments, then the char.
pub fn layout(design: &Design, muted: Paint, left: &str, right: &str, width: usize) -> String {
    let prefix = |text: &str| match text.is_empty() {
        true => String::new(),
        false => muted.wrap(text),
    };
    let first = format!("{}{left}", prefix(&design.line1_prefix));
    if design.lines == 1 {
        return match strip_width(&first) {
            0 => first,
            _ => format!("{first} "),
        };
    }
    let second = prefix(&design.line2_prefix);
    if design.fill.is_empty() {
        return format!("{first}\n{second}");
    }
    let used = strip_width(&first) + strip_width(right);
    let gap = width.saturating_sub(used + 2);
    let fill_width = design.fill.width().max(1);
    let filler = design.fill.repeat(gap / fill_width);
    let pad = " ".repeat(gap % fill_width);
    format!("{first} {}{pad} {right}\n{second}", muted.wrap(&filler))
}

fn strip_width(text: &str) -> usize {
    style::strip_ansi(text).width()
}

/// The prompt char: its color follows the last status, its symbol the vi
/// mode (insert and emacs use `char_ok` / `char_err`).
fn indicator(shared: &Shared, config: &PromptConfig, mode: &PromptEditMode) -> String {
    let ok = shared.0.lock().map(|s| s.ok).unwrap_or(true);
    let (symbol, color) = match ok {
        true => (&config.char_ok, config.ok),
        false => (&config.char_err, config.error),
    };
    let symbol = match mode {
        PromptEditMode::Vi(PromptViMode::Normal) => &config.char_vi_normal,
        PromptEditMode::Vi(PromptViMode::Visual) => &config.char_vi_visual,
        _ => symbol,
    };
    format!("{} ", color.wrap(symbol))
}

/// The full prompt, laid out by the design.
pub struct LeanPrompt {
    shared: Shared,
    config: PromptConfig,
    typed: TypedCommands,
    /// Terminal columns, for `fill`.
    width: usize,
}

impl LeanPrompt {
    fn line(&self, right: bool) -> String {
        let typed = self.typed.read().map(|t| t.clone()).unwrap_or_default();
        self.shared
            .0
            .lock()
            .map(|s| {
                let slots = if right { &s.right } else { &s.left };
                let look = Look {
                    muted: self.config.muted,
                    icons: self.config.glyphs.clone(),
                    colors: self.config.segment_colors.clone(),
                };
                let side = if right { Side::Right } else { Side::Left };
                style::draw(
                    &self.config.design,
                    &parts(slots, &look, &typed),
                    side,
                    self.config.icons,
                    self.config.background,
                    self.config.muted,
                )
            })
            .unwrap_or_default()
    }
}

impl Prompt for LeanPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        let right = match self.config.design.right_side {
            true => self.line(true),
            false => String::new(),
        };
        Cow::Owned(layout(
            &self.config.design,
            self.config.muted,
            &self.line(false),
            &right,
            self.width,
        ))
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        let design = &self.config.design;
        // With a fill the right side is already part of the first line.
        match design.right_side && !(design.lines == 2 && !design.fill.is_empty()) {
            true => Cow::Owned(self.line(true)),
            false => Cow::Borrowed(""),
        }
    }

    fn render_prompt_indicator(&self, mode: PromptEditMode) -> Cow<'_, str> {
        Cow::Owned(indicator(&self.shared, &self.config, &mode))
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Owned(format!("{} ", self.config.muted.wrap("∙")))
    }

    fn render_prompt_history_search_indicator(&self, _: PromptHistorySearch) -> Cow<'_, str> {
        Cow::Owned(format!("{} ", self.config.muted.wrap("search:")))
    }
}

/// What past prompts collapse to: just `❯ command`.
pub struct TransientPrompt {
    shared: Shared,
    config: PromptConfig,
}

impl Prompt for TransientPrompt {
    fn render_prompt_left(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        Cow::Borrowed("")
    }

    fn render_prompt_indicator(&self, _: PromptEditMode) -> Cow<'_, str> {
        Cow::Owned(indicator(
            &self.shared,
            &self.config,
            &PromptEditMode::Default,
        ))
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        Cow::Borrowed("  ")
    }

    fn render_prompt_history_search_indicator(&self, _: PromptHistorySearch) -> Cow<'_, str> {
        Cow::Borrowed("")
    }
}

/// One segment of the layout, timed on its own by `hzksh profile`.
pub struct SegmentTiming {
    pub name: &'static str,
    pub elapsed: Duration,
    /// `false` when it does not apply in this directory (only `applies` ran).
    pub applies: bool,
}

/// Runs every segment of the layout one after the other in `shell.cwd`,
/// timing each. The prompt runs them in parallel; this shows which one is
/// slow. Also returns how long indexing the directory took.
pub fn profile_segments(shell: &Shell, config: &PromptConfig) -> (Duration, Vec<SegmentTiming>) {
    let home = shell.var("HOME").map(PathBuf::from);
    let started = Instant::now();
    let dir = Arc::new(DirIndex::default().build(&shell.cwd, home.as_deref()));
    let indexing = started.elapsed();
    let env: Arc<HashMap<String, String>> = Arc::new(
        shell
            .vars
            .iter()
            .map(|(name, var)| (name.clone(), var.value.clone()))
            .collect(),
    );
    let versions = Arc::new(DiskVersionCache::open(cache_file(home.as_deref())));
    let timings = config
        .left
        .iter()
        .chain(&config.right)
        .filter_map(|name| {
            shell
                .plugins
                .registry
                .segments
                .iter()
                .find(|segment| segment.item.name() == name)
        })
        .map(|segment| {
            let job = Job {
                host: Arc::clone(&shell.plugins),
                segment: segment.clone(),
                dir: Arc::clone(&dir),
                env: Arc::clone(&env),
                versions: Arc::clone(&versions),
                status: 0,
                duration: None,
                jobs: 0,
            };
            let started = Instant::now();
            let applies = job.applies();
            if applies {
                let _ = job.render();
            }
            SegmentTiming {
                name: segment.item.name(),
                elapsed: started.elapsed(),
                applies,
            }
        })
        .collect();
    (indexing, timings)
}

/// The slowest a segment may be before the prompt draws without it.
pub const SEGMENT_BUDGET: Duration = BUDGET;

pub fn cache_file(home: Option<&Path>) -> Option<PathBuf> {
    let cache = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| home.map(|h| h.join(".cache")))?;
    Some(cache.join("hzksh/versions"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_char_follows_the_vi_mode() {
        let config = PromptConfig::from_config(&crate::config::Config::default());
        let shared: Shared = Arc::default();
        let char_for = |mode: PromptEditMode| indicator(&shared, &config, &mode);
        assert!(char_for(PromptEditMode::Emacs).contains('❯'));
        assert!(char_for(PromptEditMode::Vi(PromptViMode::Insert)).contains('❯'));
        assert!(char_for(PromptEditMode::Vi(PromptViMode::Normal)).contains('❮'));
        assert!(char_for(PromptEditMode::Vi(PromptViMode::Visual)).contains('V'));
    }

    #[test]
    fn config_defaults_and_overrides() {
        let config = crate::config::Config::parse(
            "[prompt]\nleft = [\"dir\"]\ntransient = false\n[colors]\nok = 2\n",
        )
        .unwrap();
        let prompt = PromptConfig::from_config(&config);
        assert_eq!(prompt.left, ["dir"]);
        assert!(!prompt.transient && prompt.add_newline);
        assert_eq!(prompt.ok, Paint::Fixed(2));
        assert_eq!(prompt.right.last().map(String::as_str), Some("time"));
    }

    fn fixed(text: &str) -> Slot {
        Slot::Fixed {
            text: text.into(),
            color: Paint::Fixed(31),
        }
    }

    fn join(slots: &[Slot], look: &Look, typed: &[String]) -> String {
        style::draw(
            &Design::default(),
            &parts(slots, look, typed),
            Side::Left,
            IconMode::Nerd,
            Paint::Fixed(236),
            Paint::Fixed(244),
        )
    }

    fn look() -> Look {
        Look {
            muted: Paint::Fixed(244),
            icons: Icons::default(),
            colors: SegmentColors::default(),
        }
    }

    #[test]
    fn icons_follow_the_icon_mode() {
        let out = SegmentOut::new("main", 76).icon("\u{f126}");
        let look = |text: &str| Look {
            icons: Icons::from_config(&crate::config::Config::parse(text).unwrap()),
            ..look()
        };
        assert!(
            paint("git", &out, false, &look(""))
                .plain
                .contains("\u{f126} main")
        );
        assert_eq!(
            paint("git", &out, false, &look("icons = \"unicode\"")).styled,
            "\x1b[38;5;76mmain\x1b[0m"
        );
        // Named icons take their Unicode or ASCII form, or the override.
        let git = SegmentOut::new("main \u{f431}2 \u{f457}1", 76);
        let plain = |text: &str| paint("git", &git, false, &look(text)).plain;
        assert_eq!(plain("icons = \"unicode\""), "main ⇡2 +1");
        assert_eq!(plain("icons = \"ascii\""), "main ^2 +1");
        assert_eq!(
            plain("[icons]\nmode = \"ascii\"\ngit_staged = \"S\""),
            "main ^2 S1"
        );
        let jobs = SegmentOut::new("", 70).icon(hzksh_api::icons::JOBS);
        assert_eq!(
            paint("jobs", &jobs, false, &look("icons = \"ascii\"")).plain,
            "& "
        );
        // A glyph that is not a named icon is dropped without a Nerd Font.
        let node = SegmentOut::new("v22", 70).icon("\u{e718}");
        assert_eq!(
            paint("node", &node, false, &look("icons = \"unicode\"")).plain,
            "v22"
        );
        let config = crate::config::Config::parse("icons = \"ascii\"\n").unwrap();
        assert_eq!(PromptConfig::from_config(&config).char_ok, ">");
    }

    #[test]
    fn stale_segments_are_muted_and_empty_ones_skipped() {
        let segment = |out, stale| Slot::Segment {
            name: "x",
            out,
            stale,
            placeholder: false,
            on_command: &[],
        };
        let slots = vec![
            fixed("dir"),
            segment(None, true),
            segment(Some(SegmentOut::new("main", 76).icon("I")), true),
            segment(Some(SegmentOut::new("1s", 101)), false),
        ];
        assert_eq!(
            join(&slots, &look(), &[]),
            "dir \x1b[38;5;244mI main\x1b[0m \x1b[38;5;101m1s\x1b[0m"
        );
    }

    #[test]
    fn placeholders_keep_the_width_until_the_value_arrives() {
        let mut values = LastValues::default();
        let out = SegmentOut::new("main !2", 76).icon("I");
        values.insert("git".into(), "/a".into(), out.clone());
        assert_eq!(
            values.lookup("git", Path::new("/a")),
            (Some(out.clone()), false)
        );
        assert_eq!(
            values.lookup("git", Path::new("/b")),
            (Some(out.clone()), true)
        );
        assert_eq!(values.lookup("node", Path::new("/b")), (None, false));
        let slot = |stale, placeholder| Slot::Segment {
            name: "git",
            out: Some(out.clone()),
            stale,
            placeholder,
            on_command: &[],
        };
        let drawn = join(
            &[fixed("dir"), slot(true, true), fixed("12:00")],
            &look(),
            &[],
        );
        assert_eq!(drawn, "dir           12:00", "9 cells of `I main !2`");
        let real = join(&[fixed("dir"), slot(false, true)], &look(), &[]);
        assert!(real.contains("main !2"), "a fresh value is drawn");
    }

    #[test]
    fn on_command_segments_show_only_while_typed() {
        let slots = vec![
            Slot::Segment {
                name: "x",
                out: Some(SegmentOut::new("prod", 134)),
                stale: false,
                placeholder: false,
                on_command: &["kubectl", "helm"],
            },
            fixed("12:00"),
        ];
        assert_eq!(join(&slots, &look(), &[]), "12:00");
        assert_eq!(join(&slots, &look(), &["ls".into()]), "12:00");
        assert_eq!(
            join(&slots, &look(), &["cat".into(), "helm".into()]),
            "\x1b[38;5;134mprod\x1b[0m 12:00"
        );
    }
}
