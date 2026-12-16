//! Plugins that ship with hzksh. A custom build (`hzksh rebuild`) starts
//! from this list and appends the user's plugin crates.

use hzksh_api::Plugin;

/// Built-in plugins, in load order.
pub fn bundled_plugins() -> Vec<Box<dyn Plugin>> {
    let mut plugins: Vec<Box<dyn Plugin>> = vec![
        Box::new(hzksh_seg_sys::Sys),
        Box::new(hzksh_seg_git::GitStatus),
        Box::new(hzksh_plugin_git::Git),
        Box::new(hzksh_plugin_extract::Extract),
        Box::new(hzksh_plugin_completions::Completions),
    ];
    plugins.extend(hzksh_plugin_tools::all());
    plugins.extend(hzksh_plugin_essentials::all());
    plugins.extend(hzksh_seg_lang::all());
    plugins.extend(hzksh_seg_cloud::all());
    plugins
}
