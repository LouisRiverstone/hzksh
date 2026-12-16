//! `proxy` prompt segment: the proxy host from `all_proxy`, `https_proxy`,
//! `http_proxy` or `ftp_proxy` (either case), without scheme or credentials.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::env;
use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct Proxy;

const VARIABLES: [&str; 8] = [
    "all_proxy",
    "ALL_PROXY",
    "https_proxy",
    "HTTPS_PROXY",
    "http_proxy",
    "HTTP_PROXY",
    "ftp_proxy",
    "FTP_PROXY",
];

/// `http://user:pass@proxy.local:3128/` → `proxy.local:3128`.
pub fn proxy_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    rest.trim_end_matches('/').to_owned()
}

fn proxy(ctx: &PromptCtx<'_>) -> Option<String> {
    VARIABLES.iter().find_map(|name| env(ctx, name))
}

impl Segment for Proxy {
    fn name(&self) -> &'static str {
        "proxy"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, ctx: &PromptCtx<'_>) -> bool {
        proxy(ctx).is_some()
    }
    fn render(&self, ctx: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(proxy(ctx).map(|url| SegmentOut::new(proxy_host(&url), 68).icon("\u{f0ac}")))
    }
}

hzksh_seg_common::segment_plugin!("proxy", Proxy);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn host_without_scheme_or_credentials() {
        assert_eq!(
            proxy_host("http://user:pass@proxy.local:3128/"),
            "proxy.local:3128"
        );
        assert_eq!(proxy_host("socks5://10.0.0.1:1080"), "10.0.0.1:1080");
        assert_eq!(render(&Proxy, &[]), None);
        assert_eq!(
            render(&Proxy, &[("HTTPS_PROXY", "http://p:8080")]).as_deref(),
            Some("p:8080")
        );
    }
}
