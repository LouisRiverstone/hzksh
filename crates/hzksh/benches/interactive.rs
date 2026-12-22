//! Hot paths of the interactive shell, against the targets: a prompt in
//! under 5ms, a keystroke (highlight + hint + parse) in under 1ms.
//!
//! `cargo bench -p hzksh` (from the repository: the prompt is rendered in
//! this checkout, so the git segment has real work to do).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::hint::black_box;
use std::path::Path;
use std::sync::{Arc, RwLock};

use criterion::{Criterion, criterion_group, criterion_main};
use hzksh::editor::commands::CommandIndex;
use hzksh::editor::complete::{CompletionState, ShellCompleter, split};
use hzksh::editor::highlight::ShellHighlighter;
use hzksh::plugin_host::PluginHost;
use hzksh::prompt::{Design, PromptConfig, PromptEngine};
use hzksh::shell::{Shell, Vars};
use reedline::Prompt;
use reedline::{Completer, Highlighter};

fn repo_root() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HZKSH_BENCH_DIR") {
        return dir.into();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn shell() -> Shell {
    let mut shell = Shell::new(Vars::from_env(), repo_root());
    let plugins = hzksh::bundled_plugins();
    shell.plugins = Arc::new(PluginHost::load(&plugins, &HashMap::new(), |_| true).host);
    shell
}

fn prompt(c: &mut Criterion) {
    let shell = shell();
    let cache = std::env::temp_dir().join("hzksh-bench-versions");
    let mut engine = PromptEngine::new(PromptConfig::from_config(&shell.config), Some(cache));
    // Warm the version cache and the directory index, as a session would.
    engine.render(&shell, 120);
    c.bench_function("prompt render (repo with git + rust)", |b| {
        b.iter(|| black_box(engine.render(&shell, 120)));
    });
    for name in ["lean", "rainbow"] {
        let mut config = PromptConfig::from_config(&shell.config);
        config.design = Design::preset(name).unwrap_or_default();
        let mut engine = PromptEngine::new(
            config,
            Some(std::env::temp_dir().join("hzksh-bench-versions")),
        );
        engine.render(&shell, 120);
        c.bench_function(&format!("prompt render + draw ({name})"), |b| {
            b.iter(|| {
                let prompt = engine.render(&shell, 120);
                black_box((
                    prompt.render_prompt_left().len(),
                    prompt.render_prompt_right().len(),
                ))
            });
        });
    }
}

fn keystroke(c: &mut Criterion) {
    let commands = CommandIndex::default();
    commands.refresh(&mut shell());
    // Let the background PATH scan finish.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let highlighter = ShellHighlighter {
        commands: commands.clone(),
        cwd: Arc::new(RwLock::new(repo_root())),
        typed: Arc::default(),
        theme: Arc::default(),
        completion: Arc::default(),
    };
    let line = r#"git log --oneline | grep "feat" > out.txt && echo $HOME"#;
    c.bench_function("highlight a typical line", |b| {
        b.iter(|| black_box(highlighter.highlight(black_box(line), line.len())));
    });
    c.bench_function("parse a typical line", |b| {
        b.iter(|| black_box(hzksh::parse::parse(black_box(line), &|_| None)));
    });

    let state = CompletionState {
        cwd: repo_root(),
        ..CompletionState::default()
    };
    let mut completer = ShellCompleter {
        commands,
        state: Arc::new(RwLock::new(state)),
        plugins: shell().plugins,
    };
    c.bench_function("complete a path (Tab)", |b| {
        b.iter(|| black_box(completer.complete("ls crates/plu", 13)));
    });
    c.bench_function("split for completion", |b| {
        b.iter(|| black_box(split(black_box("cat 'my fi"))));
    });
}

criterion_group!(benches, prompt, keystroke);
criterion_main!(benches);
