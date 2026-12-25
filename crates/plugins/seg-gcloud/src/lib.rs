//! `gcloud` prompt segment: the project of the active gcloud configuration,
//! while `gcloud` or `gsutil` is typed. Read from the gcloud config files.
//!
//! The project's display name is shown next to its id once known: it is
//! asked of `gcloud projects describe` in the background, once per project,
//! and kept in `$XDG_CACHE_HOME/hzksh/gcloud_projects`. The prompt never
//! waits for it.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};
use hzksh_seg_common::{env, home, ini_value};

/// Project of the active gcloud configuration: `active` (from
/// `CLOUDSDK_ACTIVE_CONFIG_NAME`), else `active_config`, else `default`.
pub fn gcloud_project(dir: &Path, active: Option<String>) -> Option<String> {
    let name = active
        .or_else(|| {
            let text = std::fs::read_to_string(dir.join("active_config")).ok()?;
            Some(text.trim().to_owned()).filter(|n| !n.is_empty())
        })
        .unwrap_or_else(|| "default".to_owned());
    let config = std::fs::read_to_string(dir.join(format!("configurations/config_{name}"))).ok()?;
    ini_value(&config, "core", "project")
}

/// `gcloud`: the project of the active gcloud configuration.
#[derive(Default)]
pub struct Gcloud {
    /// When each project's name was last asked for in this session.
    asked: Arc<Mutex<HashMap<String, Instant>>>,
}

/// A lookup that failed (offline, not signed in) is tried again after this.
const RETRY: Duration = Duration::from_secs(60);

fn names_file(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    let base = env(ctx, "XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".cache")))?;
    Some(base.join("hzksh/gcloud_projects"))
}

/// The cached name of `id`: `Some("")` when gcloud had none to give.
pub fn cached_name(text: &str, id: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(cached, _)| *cached == id)
        .map(|(_, name)| name.to_owned())
}

/// `id (Name)`, or the id alone when the name is unknown or the same.
pub fn label(id: &str, name: Option<&str>) -> String {
    match name.filter(|n| !n.is_empty() && *n != id) {
        Some(name) => format!("{id} ({name})"),
        None => id.to_owned(),
    }
}

/// Asks gcloud for the name of `id` in a thread and appends it to `file`
/// (nothing when gcloud fails).
fn fetch_name(gcloud: PathBuf, id: String, file: PathBuf) {
    std::thread::spawn(move || {
        let output = std::process::Command::new(gcloud)
            .args(["projects", "describe", &id, "--format=value(name)"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let Some(out) = output.ok().filter(|out| out.status.success()) else {
            return;
        };
        let name = String::from_utf8_lossy(&out.stdout)
            .trim()
            .replace(['\t', '\n'], " ");
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let line = format!("{id}\t{name}\n");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&file)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    });
}

impl Gcloud {
    /// The project's name if cached; otherwise starts fetching it.
    fn name(&self, ctx: &PromptCtx<'_>, id: &str) -> Option<String> {
        let file = names_file(ctx)?;
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if let Some(name) = cached_name(&text, id) {
            return Some(name);
        }
        let due = {
            let mut asked = self.asked.lock().ok()?;
            let due = asked.get(id).is_none_or(|at| at.elapsed() >= RETRY);
            if due {
                asked.insert(id.to_owned(), Instant::now());
            }
            due
        };
        let gcloud = env(ctx, "PATH")
            .and_then(|path| hzksh_seg_common::hzksh_api::find_program(&path, "gcloud"));
        if let (true, Some(gcloud)) = (due, gcloud) {
            fetch_name(gcloud, id.to_owned(), file);
        }
        None
    }

    fn out(&self, ctx: &PromptCtx<'_>, id: &str) -> SegmentOut {
        let name = self.name(ctx, id);
        SegmentOut::new(label(id, name.as_deref()), 32).icon("\u{f1a0}")
    }
}

fn gcloud_dir(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    env(ctx, "CLOUDSDK_CONFIG")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".config/gcloud")))
}

impl Segment for Gcloud {
    fn name(&self) -> &'static str {
        "gcloud"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        ["CLOUDSDK_CORE_PROJECT", "CLOUDSDK_CONFIG", "HOME"]
            .iter()
            .any(|name| env(ctx, name).is_some())
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        if let Some(project) = env(ctx, "CLOUDSDK_CORE_PROJECT") {
            return Ok(Some(self.out(ctx, &project)));
        }
        let Some(dir) = gcloud_dir(ctx) else {
            return Ok(None);
        };
        let project = gcloud_project(&dir, env(ctx, "CLOUDSDK_ACTIVE_CONFIG_NAME"));
        Ok(project.map(|p| self.out(ctx, &p)))
    }
    fn show_on_command(&self) -> &'static [&'static str] {
        &["gcloud", "gcs", "gsutil"]
    }
}

hzksh_seg_common::segment_plugin!("gcloud", Gcloud::default());

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn gcloud_project_of_active_config() {
        let home = temp("gcloud");
        let dir = home.join(".config/gcloud");
        std::fs::create_dir_all(dir.join("configurations")).unwrap();
        std::fs::write(dir.join("active_config"), "work\n").unwrap();
        std::fs::write(
            dir.join("configurations/config_work"),
            "[core]\naccount = me@example.com\nproject = billing-prod\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("configurations/config_other"),
            "[core]\nproject = other\n",
        )
        .unwrap();
        let home_text = home.display().to_string();
        assert_eq!(
            render(&Gcloud::default(), &[("HOME", &home_text)]).as_deref(),
            Some("billing-prod")
        );
        assert_eq!(
            render(
                &Gcloud::default(),
                &[
                    ("HOME", &home_text),
                    ("CLOUDSDK_ACTIVE_CONFIG_NAME", "other")
                ]
            )
            .as_deref(),
            Some("other")
        );
        assert_eq!(
            render(&Gcloud::default(), &[("CLOUDSDK_CORE_PROJECT", "env-proj")]).as_deref(),
            Some("env-proj")
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn shown_on_gcloud_tools() {
        assert!(Gcloud::default().show_on_command().contains(&"gsutil"));
    }

    #[test]
    fn names_from_the_cache() {
        let text = "a-1\tAlpha\nb-2\t\n";
        assert_eq!(cached_name(text, "a-1").as_deref(), Some("Alpha"));
        assert_eq!(cached_name(text, "b-2").as_deref(), Some(""));
        assert_eq!(cached_name(text, "c-3"), None);
        assert_eq!(label("a-1", Some("Alpha")), "a-1 (Alpha)");
        assert_eq!(label("b-2", Some("")), "b-2");
        assert_eq!(label("x", Some("x")), "x");
        assert_eq!(label("x", None), "x");
    }

    #[test]
    fn cached_name_is_shown() {
        let home = temp("gcloud-names");
        std::fs::create_dir_all(home.join(".cache/hzksh")).unwrap();
        std::fs::write(
            home.join(".cache/hzksh/gcloud_projects"),
            "env-proj\tMy App\n",
        )
        .unwrap();
        let home_text = home.display().to_string();
        assert_eq!(
            render(
                &Gcloud::default(),
                &[("HOME", &home_text), ("CLOUDSDK_CORE_PROJECT", "env-proj")]
            )
            .as_deref(),
            Some("env-proj (My App)")
        );
    }

    #[test]
    fn a_failed_lookup_is_not_cached() {
        let home = temp("gcloud-fail");
        std::fs::create_dir_all(&home).unwrap();
        let file = home.join("names");
        fetch_name(PathBuf::from("/bin/false"), "p-1".to_owned(), file.clone());
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!file.exists());
        std::fs::remove_dir_all(home).unwrap();
    }
}
