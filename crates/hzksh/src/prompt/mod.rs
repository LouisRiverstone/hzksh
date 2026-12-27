//! Lean two-line prompt. Segments render in parallel; those
//! that miss the time budget show their last value dimmed and the prompt is
//! repainted in place when they finish (async git status).

pub mod custom;
pub mod dir;
pub mod effects;
pub mod style;
pub mod versions;

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hzksh_api::{DirCtx, Owned, PromptCtx, Segment, SegmentOut};
use reedline::{Prompt, PromptEditMode, PromptHistorySearch, PromptViMode, RepaintSignal};

use crate::plugin_host::PluginHost;
use crate::shell::Shell;
use dir::{DirColors, DirIndex, render_dir};

use crate::theme::{IconMode, Icons, Paint, SegmentColors, Theme};
pub use style::Design;
use style::{Part, Side};
use unicode_width::UnicodeWidthStr;
use versions::{DiskVersionCache, Selected};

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
    pub effects: effects::Effects,
    /// The segments of `[segments.custom]`.
    pub custom: Vec<Arc<custom::Custom>>,
    /// The mark in front of each continuation line (`$PS2` wins).
    pub continuation: String,
    /// `NO_COLOR` is set: text and symbols only.
    pub plain: bool,
    /// The directory and the segments that have a link are clickable;
    /// set by the shell from `[terminal] links` and what the terminal is.
    pub links: bool,
    /// Host for the directory's `file://` link.
    pub host: String,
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
            links: false,
            host: String::new(),
            add_newline: flag("add_newline", true),
            transient: flag("transient", true),
            left: list(
                prompt,
                "left",
                &["context", "dir", "git", "jj", "hg", "svn"],
            ),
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
                    "deno",
                    "zig",
                    "uv",
                    "poetry",
                    "gradle",
                    "maven",
                    "meson",
                    "bazel",
                    "cc",
                    "dart",
                    "gleam",
                    "elm",
                    "odin",
                    "elixir",
                    "erlang",
                    "swift",
                    "kotlin",
                    "julia",
                    "crystal",
                    "nim",
                    "ocaml",
                    "r",
                    "cmake",
                    "helm",
                    "aws",
                    "kube",
                    "gcloud",
                    "azure",
                    "aws_eb",
                    "google_app_cred",
                    "terraform",
                    "pulumi",
                    "docker_context",
                    "openstack",
                    "sdkman",
                    "vagrant",
                    "nix_shell",
                    "toolbox",
                    "container",
                    "wsl",
                    "direnv",
                    "profile",
                    "timer",
                    "pomodoro",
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
                    "sudo",
                    "temperature",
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
            effects: effects::Effects::from_config(config),
            custom: custom::from_config(config),
            continuation: text("continuation", char_default("∙", ".")),
            plain: false,
        }
        .for_screen_reader(crate::ui::screen_reader(config))
    }

    /// One line read left to right: the right side's segments after the
    /// left's, nothing redrawn on the right, no transient prompt.
    fn for_screen_reader(mut self, on: bool) -> Self {
        if !on {
            return self;
        }
        let right = std::mem::take(&mut self.right);
        self.left.extend(right);
        self.design.lines = 1;
        self.design.right_side = false;
        self.design.fill.clear();
        self.transient = false;
        self
    }
}

/// `text` without its color and style sequences (`ESC [ ... m`); other
/// escapes (marks for the terminal) stay.
pub fn strip_sgr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("\x1b[") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let end = after.find(|c: char| !(c.is_ascii_digit() || c == ';' || c == ':'));
        match end {
            Some(end) if after[end..].starts_with('m') => rest = &after[end + 1..],
            _ => {
                out.push_str("\x1b[");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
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
        /// Steps left of its fade in from muted; 0: its own color.
        fade: u8,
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
    /// Effects on the drawn prompt: the share of each line shown (intro),
    /// the prompt char shifted (shake), duration and status in bold.
    reveal: Option<f32>,
    shake: bool,
    pulse: bool,
    /// The last command took much longer than this, its usual time.
    usual: Option<Duration>,
}

/// Segments the long-command pulse makes bold.
const PULSED: [&str; 2] = ["duration", "status"];

/// A segment in its color: muted while `stale`, `fade` steps of its fade in
/// away from it.
fn paint(name: &str, out: &SegmentOut, stale: bool, fade: u8, look: &Look) -> Part {
    let own = look.colors.paint(name, out.color);
    let color = match (stale, fade) {
        (true, _) => look.muted,
        (false, 0) => own,
        (false, steps) => {
            let left = f32::from(steps) / f32::from(effects::FADE_STEPS + 1);
            effects::blend(look.muted, own, 1.0 - left)
        }
    };
    let bold = out.bold || (look.pulse && PULSED.contains(&name));
    let weight = if bold { "1;" } else { "" };
    let icon = out
        .icon
        .as_deref()
        .and_then(|icon| look.icons.icon(icon))
        .map(|i| format!("{i} "))
        .unwrap_or_default();
    let slower = match (name, look.usual) {
        ("duration", Some(usual)) => {
            let usual = hzksh_seg_duration::format_duration(usual);
            format!(" ({})", crate::i18n::tr(&format!("usually ~{usual}")))
        }
        _ => String::new(),
    };
    let plain = format!("{icon}{}{slower}", look.icons.render(&out.text));
    let mut styled = format!("\x1b[{weight}{}m{plain}\x1b[0m", color.sgr());
    let mut plain = plain;
    if let Some(mark) = out.muted {
        styled.push_str(&format!("\x1b[{}m {mark}\x1b[0m", look.muted.sgr()));
        plain = format!("{plain} {mark}");
    }
    let styled = match (&out.link, look.links) {
        (Some(url), true) => style::link(url, &styled),
        _ => styled,
    };
    Part {
        styled,
        plain,
        color,
        bold,
    }
}

/// How segments are drawn: the color of stale ones and the icons allowed.
struct Look {
    muted: Paint,
    icons: Icons,
    colors: SegmentColors,
    /// The long-command pulse is on.
    pulse: bool,
    /// The last command took much longer than this, its usual time.
    usual: Option<Duration>,
    /// Segments with a link are drawn as links.
    links: bool,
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
                fade,
            } if on_command.is_empty()
                || typed.iter().any(|c| on_command.contains(&c.as_str())) =>
            {
                let part = paint(name, out, *stale, *fade, look);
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

/// Plays `frames` on the prompt of `generation` in a thread, repainting
/// after each; a newer prompt ends it.
fn animate(
    shared: &Shared,
    repaint: Option<RepaintSignal>,
    generation: u64,
    frames: Vec<effects::Frame>,
) {
    let shared = Arc::clone(shared);
    std::thread::spawn(move || {
        for (wait, change) in frames {
            std::thread::sleep(wait);
            let Ok(mut state) = shared.0.lock() else {
                return;
            };
            if state.generation != generation {
                return;
            }
            apply(&mut state, change);
            let drawn = state.drawn;
            drop(state);
            if let (true, Some(signal)) = (drawn, &repaint) {
                signal.request_repaint();
            }
        }
    });
}

fn apply(state: &mut State, change: effects::Change) {
    use effects::Change;
    match change {
        Change::Reveal(share) => state.reveal = share,
        Change::Shake(shifted) => state.shake = shifted,
        Change::Pulse(on) => state.pulse = on,
        Change::Fade { left, index } => {
            let slots = if left {
                &mut state.left
            } else {
                &mut state.right
            };
            if let Some(Slot::Segment { fade, .. }) = slots.get_mut(index) {
                *fade = fade.saturating_sub(1);
            }
        }
    }
}

/// Each segment's last value, per directory and anywhere.
#[derive(Debug, Default)]
struct LastValues {
    by_dir: HashMap<(String, PathBuf), SegmentOut>,
    by_name: HashMap<String, SegmentOut>,
}

/// Segment values kept per directory; past it, only the current
/// directory's stay.
const MAX_LAST_VALUES: usize = 1024;

impl LastValues {
    fn insert(&mut self, name: String, dir: PathBuf, out: SegmentOut) {
        if self.by_dir.len() >= MAX_LAST_VALUES {
            self.by_dir.retain(|(_, kept), _| *kept == dir);
        }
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
    /// Segments shown only for some commands, not computed until one of
    /// their commands is typed.
    deferred: DeferredJobs,
    running: Running,
    /// The session's first prompt is drawn: the intro ran.
    started: bool,
    /// A command ran since the last prompt (not a key action): its status
    /// and duration are new.
    pub command_ran: bool,
}

/// A segment shown only while one of its commands is typed: computing it
/// at every prompt (often reading a cloud tool's config) is wasted work.
struct Deferred {
    generation: u64,
    is_left: bool,
    index: usize,
    job: Job,
    cwd: PathBuf,
    on_command: &'static [&'static str],
}

type DeferredJobs = Arc<Mutex<Vec<Deferred>>>;

/// Runs segment jobs on their own threads and puts the results in the
/// prompt state.
#[derive(Clone)]
struct Spawner {
    running: Running,
    shared: Shared,
    last_values: Arc<Mutex<LastValues>>,
    repaint: Option<RepaintSignal>,
    fades: bool,
}

/// The segments being rendered, each with what newer prompts asked of it
/// meanwhile: a segment never renders twice at once.
type Running = Arc<Mutex<HashMap<&'static str, Vec<Request>>>>;

/// One segment of one prompt to render.
struct Request {
    generation: u64,
    is_left: bool,
    index: usize,
    job: Job,
    cwd: PathBuf,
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
        let versions = Selected {
            cache: &self.versions,
            dir: &self.dir,
            env: &self.env,
        };
        let ctx = PromptCtx {
            dir: &self.dir,
            env: &env,
            last_status: self.status,
            last_duration: self.duration,
            jobs: self.jobs,
            versions: &versions,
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
            deferred: DeferredJobs::default(),
            running: Running::default(),
            started: false,
            command_ran: false,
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
        let mut env: HashMap<String, String> = shell
            .vars
            .iter()
            .map(|(name, var)| (name.clone(), var.value.clone()))
            .collect();
        let shown = |name: &str| {
            self.config
                .left
                .iter()
                .chain(&self.config.right)
                .any(|n| n == name)
        };
        if shown("histcmd")
            && let Some(number) = shell.var("HISTCMD")
        {
            env.insert("HISTCMD".to_owned(), number);
        }
        let env = Arc::new(env);
        let own = self.own_segments(shell);
        let segments: HashMap<&str, &Owned<Arc<dyn Segment>>> = shell
            .plugins
            .registry
            .segments
            .iter()
            .filter(|s| !shell.plugins.is_disabled(s.owner))
            .chain(own.iter())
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

        let mut jobs: Vec<(bool, usize, Job, &'static [&'static str])> = Vec::new();
        let mut layout = |names: &[String], is_left: bool| -> Vec<Slot> {
            let mut slots = Vec::new();
            for name in names {
                if name == "dir" && crate::present::on() {
                    // Only the last folder, and no link to the whole path.
                    let short = crate::present::short_dir(&shell.cwd, home.as_deref());
                    slots.push(Slot::Fixed {
                        text: format!("\x1b[1;{}m{short}\x1b[0m", self.config.dir.anchor.sgr()),
                        color: self.config.dir.normal,
                    });
                    continue;
                }
                // `user@host` stays hidden in presentation mode.
                if name == "context" && crate::present::on() {
                    continue;
                }
                if name == "dir" {
                    let text = render_dir(&shell.cwd, home.as_deref(), width / 2, &self.config.dir);
                    let text = self.dir_icons(&shell.cwd, home.as_deref(), &dir, text);
                    let text = match self.config.links {
                        true => style::link(
                            &crate::terminal::file_url(&shell.cwd, &self.config.host),
                            &text,
                        ),
                        false => text,
                    };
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
                let on_command = segment.item.show_on_command();
                // A deferred segment checks whether it applies when it runs.
                if on_command.is_empty() && !job.applies() {
                    continue;
                }
                let (stale, placeholder) = self
                    .last_values
                    .lock()
                    .map(|values| values.lookup(name, &shell.cwd))
                    .unwrap_or_default();
                jobs.push((is_left, slots.len(), job, on_command));
                slots.push(Slot::Segment {
                    name: segment.item.name(),
                    out: stale,
                    stale: true,
                    placeholder,
                    on_command,
                    fade: 0,
                });
            }
            slots
        };
        let with_project = |names: &[String], extra: &[String]| -> Vec<String> {
            names
                .iter()
                .chain(extra.iter().filter(|name| !names.contains(name)))
                .cloned()
                .collect()
        };
        let mut left_names = with_project(&self.config.left, &shell.projects.left);
        if crate::present::on() {
            left_names.insert(0, "present".to_owned());
        }
        let left = layout(&left_names, true);
        let right = layout(
            &with_project(&self.config.right, &shell.projects.right),
            false,
        );
        let effects = self.config.effects;
        let intro = effects.intro && !std::mem::replace(&mut self.started, true);
        let ran = std::mem::take(&mut self.command_ran);
        let shake = effects.error_shake && ran && effects::is_failure(shell.last_status);
        let pulse = effects.long_command
            && ran
            && shell.last_duration.is_some_and(|d| d >= effects.long_after);
        let usual = shell
            .usual_duration
            .zip(shell.last_duration)
            .filter(|(usual, took)| ran && crate::estimate::much_slower(*took, *usual))
            .map(|(usual, _)| usual);

        let (now, later): (Vec<_>, Vec<_>) = jobs
            .into_iter()
            .partition(|(_, _, _, on_command)| on_command.is_empty());
        if let Ok(mut deferred) = self.deferred.lock() {
            *deferred = later
                .into_iter()
                .map(|(is_left, index, job, on_command)| Deferred {
                    generation,
                    is_left,
                    index,
                    job,
                    cwd: shell.cwd.clone(),
                    on_command,
                })
                .collect();
        }
        {
            let (lock, _) = &*self.shared;
            if let Ok(mut state) = lock.lock() {
                *state = State {
                    generation,
                    left,
                    right,
                    ok: shell.last_status == 0,
                    pending: now.len(),
                    drawn: false,
                    reveal: intro.then_some(0.0),
                    shake: false,
                    pulse,
                    usual,
                };
            }
        }
        let spawner = self.spawner();
        for (is_left, index, job, _) in now {
            spawner.spawn(generation, is_left, index, job, shell.cwd.clone());
        }
        self.wait();
        let runs = [
            (intro, effects::intro_frames as fn() -> Vec<effects::Frame>),
            (shake, effects::shake_frames),
            (pulse, effects::pulse_frames),
        ];
        for (_, frames) in runs.iter().filter(|(on, _)| *on) {
            animate(&self.shared, self.repaint.clone(), generation, frames());
        }
        let mut config = self.config.clone();
        if let Some(mark) = shell.var("PS2").filter(|mark| !mark.is_empty()) {
            config.continuation = mark.trim_end().to_owned();
        }
        config.plain = shell.var("NO_COLOR").is_some_and(|value| !value.is_empty());
        LeanPrompt {
            shared: Arc::clone(&self.shared),
            config,
            typed: Arc::clone(&self.typed),
            deferred: Arc::clone(&self.deferred),
            spawner: self.spawner(),
            width,
            columns: columns(),
        }
    }

    /// The segments the shell makes itself, not a plugin: `histcmd`, `profile`,
    /// `present`, `timer`, `pomodoro` and the
    /// custom ones, each knowing the shell function its command calls.
    fn own_segments(&self, shell: &Shell) -> Vec<Owned<Arc<dyn Segment>>> {
        let mut own: Vec<Owned<Arc<dyn Segment>>> = vec![
            Owned {
                owner: custom::OWNER,
                item: Arc::new(custom::HistNumber),
            },
            Owned {
                owner: custom::OWNER,
                item: Arc::new(custom::ProfileName),
            },
            Owned {
                owner: custom::OWNER,
                item: Arc::new(custom::PresentMark),
            },
            Owned {
                owner: custom::OWNER,
                item: Arc::new(custom::TimerLeft),
            },
            Owned {
                owner: custom::OWNER,
                item: Arc::new(custom::PomodoroPhase),
            },
        ];
        for segment in &self.config.custom {
            let name = segment.first_word();
            let definition = shell
                .functions
                .get(name)
                .map(|body| crate::parse::print::function(name, body))
                .unwrap_or_default();
            segment.set_function(definition);
            own.push(Owned {
                owner: custom::OWNER,
                item: Arc::clone(segment) as Arc<dyn Segment>,
            });
        }
        own
    }

    fn spawner(&self) -> Spawner {
        Spawner {
            running: Arc::clone(&self.running),
            shared: Arc::clone(&self.shared),
            last_values: Arc::clone(&self.last_values),
            repaint: self.repaint.clone(),
            fades: self.config.effects.segment_fade,
        }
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

impl Spawner {
    /// Renders on a thread of its own; while the segment is still busy with
    /// an earlier prompt, the newest request waits for it (the prompt shows
    /// the last value until then).
    fn spawn(&self, generation: u64, is_left: bool, index: usize, job: Job, cwd: PathBuf) {
        let name = job.segment.item.name();
        let request = Request {
            generation,
            is_left,
            index,
            job,
            cwd,
        };
        let Ok(mut running) = self.running.lock() else {
            return;
        };
        if let Some(waiting) = running.get_mut(name) {
            waiting.retain(|other| other.generation >= generation);
            waiting.push(request);
            return;
        }
        running.insert(name, Vec::new());
        drop(running);
        let spawner = self.clone();
        std::thread::spawn(move || {
            let mut next = Some(request);
            while let Some(request) = next {
                spawner.run(request);
                let Ok(mut running) = spawner.running.lock() else {
                    return;
                };
                next = running.get_mut(name).and_then(Vec::pop);
                if next.is_none() {
                    running.remove(name);
                }
            }
        });
    }

    fn run(&self, request: Request) {
        let Request {
            generation,
            is_left,
            index,
            job,
            cwd,
        } = request;
        let shared = Arc::clone(&self.shared);
        let last_values = Arc::clone(&self.last_values);
        let repaint = self.repaint.clone();
        let fades = self.fades;
        let deferred = !job.segment.item.show_on_command().is_empty();
        let out = match deferred && !job.applies() {
            true => None,
            false => job.render(),
        };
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
        // Drawn muted already: it fades to its color.
        let fade = fades && state.drawn;
        let slots = if is_left {
            &mut state.left
        } else {
            &mut state.right
        };
        if let Some(Slot::Segment {
            out: value,
            stale,
            placeholder,
            fade: steps,
            ..
        }) = slots.get_mut(index)
        {
            *steps = match fade && value.is_some() && out.is_some() {
                true => effects::FADE_STEPS,
                false => 0,
            };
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
        drop(state);
        if fade {
            animate(
                &shared,
                repaint,
                generation,
                effects::fade_frames(is_left, index),
            );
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
fn indicator(
    shared: &Shared,
    config: &PromptConfig,
    mode: &PromptEditMode,
    moving: bool,
) -> String {
    let (ok, revealing, shake) = shared
        .0
        .lock()
        .map(|s| (s.ok, s.reveal.is_some(), s.shake))
        .unwrap_or((true, false, false));
    let failed_plain;
    let (symbol, color) = match ok {
        true => (&config.char_ok, config.ok),
        // Without color a failure needs its own mark.
        false if config.plain && config.char_err == config.char_ok => {
            failed_plain = format!("!{}", config.char_err);
            (&failed_plain, config.error)
        }
        false => (&config.char_err, config.error),
    };
    let symbol = match mode {
        PromptEditMode::Vi(PromptViMode::Normal) => &config.char_vi_normal,
        PromptEditMode::Vi(PromptViMode::Visual) => &config.char_vi_visual,
        _ => symbol,
    };
    // The intro shows the char last; the shake moves it one column right,
    // into its trailing space, so nothing after it moves.
    let drawn = match (moving && revealing, moving && shake) {
        (true, _) => " ".repeat(UnicodeWidthStr::width(symbol.as_str()) + 1),
        (false, true) => format!(" {}", color.wrap(symbol)),
        (false, false) => format!("{} ", color.wrap(symbol)),
    };
    match config.plain {
        true => strip_sgr(&drawn),
        false => drawn,
    }
}

/// The full prompt, laid out by the design.
pub struct LeanPrompt {
    shared: Shared,
    config: PromptConfig,
    typed: TypedCommands,
    deferred: DeferredJobs,
    spawner: Spawner,
    /// Terminal columns, for `fill`.
    width: usize,
    /// What the terminal said when this prompt was made: another answer on
    /// a repaint means it was resized.
    columns: Option<usize>,
}

// One ioctl: `crossterm::terminal::size` runs `tput` without a terminal.
fn columns() -> Option<usize> {
    crate::capture::window_size(nix::libc::STDOUT_FILENO)
        .map(|size| usize::from(size.ws_col))
        .filter(|columns| *columns > 0)
}

/// The width to fill now: the one asked for, until the terminal is resized.
fn width_now(asked: usize, then: Option<usize>, now: Option<usize>) -> usize {
    match now {
        Some(now) if then != Some(now) => now,
        _ => asked,
    }
}

impl LeanPrompt {
    /// The intro's share of each line, while it runs.
    fn reveal(&self) -> Option<f32> {
        self.shared.0.lock().ok().and_then(|s| s.reveal)
    }

    /// Starts the deferred segments whose command is now typed; each one
    /// repaints the prompt when it is ready.
    fn start_typed(&self, typed: &[String]) {
        if typed.is_empty() {
            return;
        }
        let Ok(mut deferred) = self.deferred.lock() else {
            return;
        };
        let (wanted, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *deferred)
            .into_iter()
            .partition(|d| typed.iter().any(|c| d.on_command.contains(&c.as_str())));
        *deferred = rest;
        drop(deferred);
        for d in wanted {
            match self.spawner.shared.0.lock() {
                Ok(mut state) if state.generation == d.generation => state.pending += 1,
                _ => continue,
            }
            self.spawner
                .spawn(d.generation, d.is_left, d.index, d.job, d.cwd);
        }
    }

    fn line(&self, right: bool) -> String {
        let typed = self.typed.read().map(|t| t.clone()).unwrap_or_default();
        self.start_typed(&typed);
        self.shared
            .0
            .lock()
            .map(|s| {
                let slots = if right { &s.right } else { &s.left };
                let look = Look {
                    muted: self.config.muted,
                    icons: self.config.glyphs.clone(),
                    colors: self.config.segment_colors.clone(),
                    pulse: s.pulse,
                    usual: s.usual,
                    links: self.config.links,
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
        let full = layout(
            &self.config.design,
            self.config.muted,
            &self.line(false),
            &right,
            width_now(self.width, self.columns, columns()),
        );
        let full = match self.config.plain {
            true => strip_sgr(&full),
            false => full,
        };
        match self.reveal() {
            Some(share) => Cow::Owned(effects::reveal(&full, share)),
            None => Cow::Owned(full),
        }
    }

    fn render_prompt_right(&self) -> Cow<'_, str> {
        // The right side shows once the intro has uncovered the left.
        if self.reveal().is_some() {
            return Cow::Borrowed("");
        }
        let design = &self.config.design;
        // With a fill the right side is already part of the first line.
        match design.right_side && !(design.lines == 2 && !design.fill.is_empty()) {
            true if self.config.plain => Cow::Owned(strip_sgr(&self.line(true))),
            true => Cow::Owned(self.line(true)),
            false => Cow::Borrowed(""),
        }
    }

    fn render_prompt_indicator(&self, mode: PromptEditMode) -> Cow<'_, str> {
        Cow::Owned(indicator(&self.shared, &self.config, &mode, true))
    }

    fn render_prompt_multiline_indicator(&self) -> Cow<'_, str> {
        let mark = match self.config.plain {
            true => self.config.continuation.clone(),
            false => self.config.muted.wrap(&self.config.continuation),
        };
        Cow::Owned(format!("{mark} "))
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
            false,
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
    /// Runs only while one of these commands is typed; empty: every prompt.
    pub on_command: &'static [&'static str],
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
                on_command: segment.item.show_on_command(),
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

    #[test]
    fn colors_go_and_terminal_marks_stay() {
        let text = "\x1b[38;5;76m❯\x1b[0m \x1b]133;A\x07\x1b[1;38;2;1;2;3mdir\x1b[0m";
        assert_eq!(strip_sgr(text), "❯ \x1b]133;A\x07dir");
        assert_eq!(strip_sgr("a\x1b[2Kb"), "a\x1b[2Kb");
    }

    #[test]
    fn a_screen_reader_gets_one_line_without_icons() {
        let config = crate::config::Config::parse("[ui]\nscreen_reader = true\n").unwrap();
        let prompt = PromptConfig::from_config(&config);
        assert_eq!(prompt.design.lines, 1);
        assert!(prompt.right.is_empty() && !prompt.design.right_side && !prompt.transient);
        assert!(prompt.left.iter().any(|name| name == "status"));
        assert_eq!(prompt.icons, IconMode::Ascii);
        assert!(!crate::ui::motion_enabled(&config));
        let off = crate::config::Config::parse("[ui]\nscreen_reader = false\n").unwrap();
        assert_eq!(PromptConfig::from_config(&off).design.lines, 2);
    }

    use super::*;

    #[test]
    fn last_values_stay_bounded() {
        let mut values = LastValues::default();
        let out = SegmentOut::new("v", 1);
        for n in 0..MAX_LAST_VALUES * 3 {
            values.insert("git".into(), PathBuf::from(format!("/d/{n}")), out.clone());
            assert!(values.by_dir.len() <= MAX_LAST_VALUES);
        }
        let last = PathBuf::from(format!("/d/{}", MAX_LAST_VALUES * 3 - 1));
        assert_eq!(values.lookup("git", &last), (Some(out.clone()), false));
        // Another directory still gets a placeholder of the right width.
        assert_eq!(values.lookup("git", Path::new("/new")), (Some(out), true));
    }

    mod busy {
        use std::sync::atomic::AtomicUsize;

        use hzksh_api::{
            Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
        };

        use super::*;

        static NOW: AtomicUsize = AtomicUsize::new(0);
        static MOST: AtomicUsize = AtomicUsize::new(0);
        static RENDERS: AtomicUsize = AtomicUsize::new(0);

        struct Slow;
        impl Segment for Slow {
            fn name(&self) -> &'static str {
                "slow"
            }
            fn side(&self) -> Side {
                Side::Right
            }
            fn applies(&self, _: &PromptCtx<'_>) -> bool {
                true
            }
            fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
                MOST.fetch_max(NOW.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(600));
                NOW.fetch_sub(1, Ordering::SeqCst);
                RENDERS.fetch_add(1, Ordering::SeqCst);
                Ok(Some(SegmentOut::new("done", 32)))
            }
        }

        struct SlowPlugin;
        impl Plugin for SlowPlugin {
            fn name(&self) -> &'static str {
                "slow"
            }
            fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
                registry.segment(Slow);
                Ok(())
            }
        }

        #[test]
        fn a_busy_segment_is_not_started_again() {
            let mut shell = Shell::new(crate::shell::Vars::default(), "/".into());
            let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(SlowPlugin)];
            let loaded = PluginHost::load(&plugins, &HashMap::new(), |_| true);
            shell.plugins = Arc::new(loaded.host);
            let config = crate::config::Config::parse("[prompt]\nright = [\"slow\"]\n").unwrap();
            let mut engine = PromptEngine::new(PromptConfig::from_config(&config), None);
            for _ in 0..20 {
                engine.render(&shell, 80);
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            while !engine.running.lock().unwrap().is_empty() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(MOST.load(Ordering::SeqCst), 1);
            // The first, then the newest of the rest.
            assert_eq!(RENDERS.load(Ordering::SeqCst), 2);
        }
    }

    mod deferred {
        use std::sync::atomic::AtomicUsize;

        use hzksh_api::{
            Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
        };

        use super::*;

        static RENDERS: AtomicUsize = AtomicUsize::new(0);

        struct Cloud;
        impl Segment for Cloud {
            fn name(&self) -> &'static str {
                "cloud"
            }
            fn side(&self) -> Side {
                Side::Right
            }
            fn applies(&self, _: &PromptCtx<'_>) -> bool {
                true
            }
            fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
                RENDERS.fetch_add(1, Ordering::SeqCst);
                Ok(Some(SegmentOut::new("prod-sub", 32)))
            }
            fn show_on_command(&self) -> &'static [&'static str] {
                &["az"]
            }
        }

        struct CloudPlugin;
        impl Plugin for CloudPlugin {
            fn name(&self) -> &'static str {
                "cloud"
            }
            fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
                registry.segment(Cloud);
                Ok(())
            }
        }

        #[test]
        fn a_command_segment_runs_only_once_its_command_is_typed() {
            let plugins: Vec<Box<dyn Plugin>> = vec![Box::new(CloudPlugin)];
            let loaded = crate::plugin_host::PluginHost::load(&plugins, &HashMap::new(), |_| true);
            let mut shell = Shell::new(crate::shell::Vars::default(), std::env::temp_dir());
            shell.plugins = Arc::new(loaded.host);
            let mut config = PromptConfig::from_config(&crate::config::Config::default());
            config.left = vec![];
            config.right = vec!["cloud".into()];
            let mut engine = PromptEngine::new(config, None);
            let typed = TypedCommands::default();
            engine.set_typed_commands(Arc::clone(&typed));

            for _ in 0..3 {
                let prompt = engine.render(&shell, 80);
                assert!(!prompt.line(true).contains("prod-sub"));
            }
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(
                RENDERS.load(Ordering::SeqCst),
                0,
                "rendered with no command typed"
            );

            let prompt = engine.render(&shell, 80);
            *typed.write().unwrap() = vec!["az".into()];
            prompt.line(true);
            let deadline = Instant::now() + Duration::from_secs(5);
            while !prompt.line(true).contains("prod-sub") {
                assert!(Instant::now() < deadline, "the typed segment never showed");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(RENDERS.load(Ordering::SeqCst), 1);
        }
    }

    #[test]
    fn prompt_char_follows_the_vi_mode() {
        let config = PromptConfig::from_config(&crate::config::Config::default());
        let shared: Shared = Arc::default();
        let char_for = |mode: PromptEditMode| indicator(&shared, &config, &mode, true);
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
            pulse: false,
            usual: None,
            links: false,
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
            paint("git", &out, false, 0, &look(""))
                .plain
                .contains("\u{f126} main")
        );
        assert_eq!(
            paint("git", &out, false, 0, &look("icons = \"unicode\"")).styled,
            "\x1b[38;5;76mmain\x1b[0m"
        );
        // Named icons take their Unicode or ASCII form, or the override.
        let git = SegmentOut::new("main \u{f431}2 \u{f457}1", 76);
        let plain = |text: &str| paint("git", &git, false, 0, &look(text)).plain;
        assert_eq!(plain("icons = \"unicode\""), "main ⇡2 +1");
        assert_eq!(plain("icons = \"ascii\""), "main ^2 +1");
        assert_eq!(
            plain("[icons]\nmode = \"ascii\"\ngit_staged = \"S\""),
            "main ^2 S1"
        );
        let jobs = SegmentOut::new("", 70).icon(hzksh_api::icons::JOBS);
        assert_eq!(
            paint("jobs", &jobs, false, 0, &look("icons = \"ascii\"")).plain,
            "& "
        );
        // A glyph that is not a named icon is dropped without a Nerd Font.
        let node = SegmentOut::new("v22", 70).icon("\u{e718}");
        assert_eq!(
            paint("node", &node, false, 0, &look("icons = \"unicode\"")).plain,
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
            fade: 0,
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
            fade: 0,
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
                fade: 0,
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

    #[test]
    fn linked_segments_are_links_only_when_asked() {
        let out = SegmentOut::new("main", 76).link("https://example.com/r/tree/main");
        let plain = paint("git", &out, false, 0, &look());
        assert!(!plain.styled.contains("\x1b]8;"));
        let linked = paint(
            "git",
            &out,
            false,
            0,
            &Look {
                links: true,
                ..look()
            },
        );
        assert!(
            linked
                .styled
                .starts_with("\x1b]8;;https://example.com/r/tree/main\x1b\\")
        );
        assert_eq!(linked.plain, plain.plain);
        assert_eq!(style::strip_ansi(&linked.styled), "main");
        let cut = effects::reveal_line(&linked.styled, 2);
        assert_eq!(style::strip_ansi(&cut), "ma");
        assert!(cut.ends_with("\x1b]8;;\x1b\\"));
    }

    #[test]
    fn a_much_slower_run_says_its_usual_time() {
        let slower = Look {
            usual: Some(Duration::from_secs(12)),
            ..look()
        };
        let out = SegmentOut::new("40s", 101);
        assert_eq!(
            paint("duration", &out, false, 0, &slower).plain,
            "40s (usually ~12s)"
        );
        assert_eq!(paint("status", &out, false, 0, &slower).plain, "40s");
    }

    #[test]
    fn pulse_bolds_duration_and_status_only() {
        let pulsing = Look {
            pulse: true,
            ..look()
        };
        let out = SegmentOut::new("12s", 101);
        assert!(
            paint("duration", &out, false, 0, &pulsing)
                .styled
                .starts_with("\x1b[1;")
        );
        assert!(paint("status", &out, false, 0, &pulsing).bold);
        assert!(!paint("git", &out, false, 0, &pulsing).bold);
        assert!(!paint("duration", &out, false, 0, &look()).bold);
    }

    #[test]
    fn a_fading_segment_starts_near_muted() {
        let out = SegmentOut::new("main", 76);
        let own = paint("git", &out, false, 0, &look()).color;
        let first = paint("git", &out, false, effects::FADE_STEPS, &look()).color;
        let last = paint("git", &out, false, 1, &look()).color;
        assert_eq!(own, Paint::Fixed(76));
        assert!(first != own && last != own && first != last);
        assert_eq!(
            paint("git", &out, true, 2, &look()).color,
            Paint::Fixed(244)
        );
    }

    #[test]
    fn intro_hides_and_shake_shifts_the_prompt_char() {
        let shared: Shared = Arc::default();
        let config = PromptConfig::from_config(&crate::config::Config::default());
        let mode = PromptEditMode::Default;
        if let Ok(mut state) = shared.0.lock() {
            state.ok = true;
        }
        let at_rest = indicator(&shared, &config, &mode, true);
        assert!(at_rest.ends_with("❯\x1b[0m "));
        if let Ok(mut state) = shared.0.lock() {
            apply(&mut state, effects::Change::Shake(true));
        }
        let shaken = indicator(&shared, &config, &mode, true);
        assert!(shaken.starts_with(' ') && shaken.ends_with("❯\x1b[0m"));
        assert_eq!(
            indicator(&shared, &config, &mode, false),
            at_rest,
            "transient stays"
        );
        if let Ok(mut state) = shared.0.lock() {
            apply(&mut state, effects::Change::Shake(false));
            apply(&mut state, effects::Change::Reveal(Some(0.4)));
        }
        assert_eq!(
            indicator(&shared, &config, &mode, true),
            "  ",
            "hidden, same width"
        );
    }

    #[test]
    fn fade_steps_count_down() {
        let mut state = State {
            left: vec![Slot::Segment {
                name: "git",
                out: Some(SegmentOut::new("main", 76)),
                stale: false,
                placeholder: false,
                on_command: &[],
                fade: 2,
            }],
            ..State::default()
        };
        let step = effects::Change::Fade {
            left: true,
            index: 0,
        };
        apply(&mut state, step);
        apply(&mut state, step);
        apply(&mut state, step);
        assert!(matches!(state.left[0], Slot::Segment { fade: 0, .. }));
    }
}
