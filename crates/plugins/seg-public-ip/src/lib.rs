//! `public_ip` prompt segment: the public IPv4 address. It never waits on the
//! network: the address is cached in `$XDG_CACHE_HOME/hzksh/public_ip` and
//! refreshed in the background (with `curl`) when older than
//! `[plugins.public_ip] refresh_secs` (default 300).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use hzksh_seg_common::hzksh_api::{
    Plugin, PluginConfig, PluginError, PromptCtx, Registry, Segment, SegmentOut, Side,
};
use hzksh_seg_common::{env, home};

const SERVICE: &str = "https://api.ipify.org";

pub struct PublicIp {
    pub refresh: Duration,
    refreshing: Arc<AtomicBool>,
}

impl PublicIp {
    pub fn new(refresh: Duration) -> Self {
        Self {
            refresh,
            refreshing: Arc::new(AtomicBool::new(false)),
        }
    }
}

fn cache_file(ctx: &PromptCtx<'_>) -> Option<PathBuf> {
    let base = env(ctx, "XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home(ctx).map(|h| h.join(".cache")))?;
    Some(base.join("hzksh/public_ip"))
}

/// A plausible IPv4 address, so an error page never ends up in the prompt.
pub fn parse_ip(text: &str) -> Option<String> {
    let text = text.trim();
    text.parse::<std::net::Ipv4Addr>()
        .ok()
        .map(|_| text.to_owned())
}

fn is_stale(file: &Path, refresh: Duration) -> bool {
    let modified = std::fs::metadata(file).and_then(|m| m.modified());
    let age = modified
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok());
    age.is_none_or(|age| age >= refresh)
}

/// Fetches the address in a thread; at most one fetch at a time.
fn refresh(file: PathBuf, busy: Arc<AtomicBool>) {
    if busy.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(move || {
        let output = std::process::Command::new("curl")
            .args(["-fsS", "--max-time", "5", SERVICE])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let ip = output
            .ok()
            .and_then(|out| parse_ip(&String::from_utf8_lossy(&out.stdout)));
        if let (Some(ip), Some(dir)) = (ip, file.parent()) {
            let staged = file.with_extension(format!("tmp-{}", std::process::id()));
            let written = std::fs::create_dir_all(dir)
                .and_then(|()| std::fs::write(&staged, ip))
                .and_then(|()| std::fs::rename(&staged, &file));
            if written.is_err() {
                let _ = std::fs::remove_file(&staged);
            }
        }
        busy.store(false, Ordering::Release);
    });
}

impl Segment for PublicIp {
    fn name(&self) -> &'static str {
        "public_ip"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        cache_file(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        let Some(file) = cache_file(ctx) else {
            return Ok(None);
        };
        if is_stale(&file, self.refresh) {
            refresh(file.clone(), Arc::clone(&self.refreshing));
        }
        let ip = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| parse_ip(&text));
        Ok(ip.map(|ip| SegmentOut::new(ip, 94).icon("\u{f0ac}")))
    }
}

pub struct PublicIpPlugin;

impl Plugin for PublicIpPlugin {
    fn name(&self) -> &'static str {
        "public_ip"
    }
    fn init(&self, registry: &mut Registry, config: &PluginConfig) -> Result<(), PluginError> {
        let secs = u64::try_from(config.int("refresh_secs", 300)).unwrap_or(300);
        registry.segment(PublicIp::new(Duration::from_secs(secs)));
        Ok(())
    }
}

/// The plugin of the `public_ip` segment.
pub fn plugin() -> PublicIpPlugin {
    PublicIpPlugin
}

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::{render, temp};

    use super::*;

    #[test]
    fn only_valid_addresses() {
        assert_eq!(parse_ip("203.0.113.7\n").as_deref(), Some("203.0.113.7"));
        assert_eq!(parse_ip("<html>error</html>"), None);
    }

    #[test]
    fn shows_the_cached_address() {
        let cache = temp("public-ip");
        std::fs::create_dir_all(cache.join("hzksh")).unwrap();
        std::fs::write(cache.join("hzksh/public_ip"), "203.0.113.7").unwrap();
        let segment = PublicIp::new(Duration::from_secs(3600));
        let cache_text = cache.display().to_string();
        assert_eq!(
            render(&segment, &[("XDG_CACHE_HOME", &cache_text)]).as_deref(),
            Some("203.0.113.7")
        );
        assert!(
            !segment.refreshing.load(Ordering::Acquire),
            "fresh cache: no fetch"
        );
        std::fs::remove_dir_all(cache).unwrap();
    }
}
