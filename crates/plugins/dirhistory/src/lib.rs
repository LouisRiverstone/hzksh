//! `dirhistory`: Alt+Left / Alt+Right walk back and forward through visited
//! directories, Alt+Up goes to the parent, Alt+Down into the first
//! subdirectory.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use hzksh_api::{
    Hook, HookEvent, KeyAction, KeyOutcome, LineBuffer, Plugin, PluginConfig, PluginError,
    Registry, Shell,
};

/// Visits kept in each direction.
const LIMIT: usize = 30;

#[derive(Debug, Default)]
pub struct Trail {
    back: Vec<PathBuf>,
    forward: Vec<PathBuf>,
    /// Set while a key moves us, so the chpwd hook does not record it.
    walking: bool,
}

impl Trail {
    pub fn visit(&mut self, from: &Path) {
        if self.walking {
            return;
        }
        self.back.push(from.to_owned());
        if self.back.len() > LIMIT {
            self.back.remove(0);
        }
        self.forward.clear();
    }

    /// Next directory going back (or forward).
    pub fn peek(&self, back: bool) -> Option<PathBuf> {
        match back {
            true => self.back.last().cloned(),
            false => self.forward.last().cloned(),
        }
    }

    /// Takes that directory off, recording `current` on the opposite stack:
    /// call it once the move worked.
    pub fn step(&mut self, current: &Path, back: bool) -> Option<PathBuf> {
        let (from, to) = match back {
            true => (&mut self.back, &mut self.forward),
            false => (&mut self.forward, &mut self.back),
        };
        let target = from.pop()?;
        to.push(current.to_owned());
        Some(target)
    }
}

type Shared = Arc<Mutex<Trail>>;

pub struct DirHistory;

#[derive(Clone, Copy)]
enum Move {
    Back,
    Forward,
    Up,
    Down,
}

struct Walk {
    trail: Shared,
    direction: Move,
}

struct Record(Shared);

impl Plugin for DirHistory {
    fn name(&self) -> &'static str {
        "dirhistory"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        let trail = Shared::default();
        registry.hook(Record(Arc::clone(&trail)));
        for (key, direction) in [
            ("alt-left", Move::Back),
            ("alt-right", Move::Forward),
            ("alt-up", Move::Up),
            ("alt-down", Move::Down),
        ] {
            let walk = Walk {
                trail: Arc::clone(&trail),
                direction,
            };
            registry.bind(key.parse::<hzksh_api::Key>()?, walk);
        }
        Ok(())
    }
}

impl Hook for Record {
    fn call(&self, event: &HookEvent<'_>, _: &mut dyn Shell) -> Result<(), PluginError> {
        let HookEvent::Chpwd { old, .. } = event else {
            return Ok(());
        };
        if let Ok(mut trail) = self.0.lock() {
            trail.visit(old);
        }
        Ok(())
    }
}

fn first_subdir(dir: &Path) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs.into_iter().next()
}

impl KeyAction for Walk {
    fn act(&self, _: &mut LineBuffer, shell: &mut dyn Shell) -> Result<KeyOutcome, PluginError> {
        let current = shell.cwd().to_owned();
        let Ok(mut trail) = self.trail.lock() else {
            return Ok(KeyOutcome::Redraw);
        };
        let target = match self.direction {
            Move::Back => trail.peek(true),
            Move::Forward => trail.peek(false),
            Move::Up => current.parent().map(Path::to_owned),
            Move::Down => first_subdir(&current),
        };
        let Some(target) = target else {
            return Ok(KeyOutcome::Redraw);
        };
        let walking = matches!(self.direction, Move::Back | Move::Forward);
        trail.walking = walking;
        drop(trail);
        let result = shell.chdir(&target);
        if let Ok(mut trail) = self.trail.lock() {
            trail.walking = false;
            if walking && result.is_ok() {
                trail.step(&current, matches!(self.direction, Move::Back));
            }
        }
        result.map(|()| KeyOutcome::Redraw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_and_forward_walk_the_trail() {
        let mut trail = Trail::default();
        trail.visit(Path::new("/a"));
        trail.visit(Path::new("/b"));
        // now in /c
        assert_eq!(trail.step(Path::new("/c"), true), Some("/b".into()));
        assert_eq!(trail.step(Path::new("/b"), true), Some("/a".into()));
        assert_eq!(trail.step(Path::new("/a"), true), None);
        assert_eq!(trail.step(Path::new("/a"), false), Some("/b".into()));
        trail.visit(Path::new("/b"));
        assert_eq!(
            trail.step(Path::new("/x"), false),
            None,
            "a new visit drops forward"
        );
    }

    #[test]
    fn walking_is_not_recorded() {
        let mut trail = Trail {
            walking: true,
            ..Trail::default()
        };
        trail.visit(Path::new("/a"));
        assert!(trail.back.is_empty());
    }

    struct NoWay(PathBuf);

    impl Shell for NoWay {
        fn cwd(&self) -> &Path {
            &self.0
        }
        fn chdir(&mut self, path: &Path) -> Result<(), PluginError> {
            if path == Path::new("/gone") {
                return Err(PluginError::new("CD", "gone"));
            }
            self.0 = path.to_owned();
            Ok(())
        }
        fn var(&self, _: &str) -> Option<String> {
            None
        }
        fn set_var(&mut self, _: &str, _: &str, _: bool) {}
        fn unset_var(&mut self, _: &str) {}
        fn last_status(&self) -> i32 {
            0
        }
        fn history(&self, _: usize) -> Vec<String> {
            Vec::new()
        }
        fn env(&self) -> Vec<(String, String)> {
            Vec::new()
        }
    }

    #[test]
    fn a_failed_walk_keeps_the_trail() {
        let trail = Shared::default();
        trail.lock().unwrap().visit(Path::new("/gone"));
        let walk = Walk {
            trail: Arc::clone(&trail),
            direction: Move::Back,
        };
        let mut shell = NoWay("/here".into());
        assert!(walk.act(&mut LineBuffer::default(), &mut shell).is_err());
        let trail = trail.lock().unwrap();
        assert_eq!(trail.back, [PathBuf::from("/gone")]);
        assert!(trail.forward.is_empty(), "{:?}", trail.forward);
    }
}
