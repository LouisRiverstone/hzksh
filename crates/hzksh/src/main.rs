use std::process::ExitCode;

use hzksh_api::Plugin;

/// Plugins compiled into this binary, in load order.
fn plugins() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(hzksh_seg_sys::Sys),
        Box::new(hzksh_seg_git::GitStatus),
    ]
}

fn main() -> ExitCode {
    hzksh::run(plugins())
}
