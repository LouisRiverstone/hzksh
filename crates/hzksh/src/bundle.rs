//! Plugins that ship with hzksh. A custom build (`hzksh rebuild`) starts
//! from this list and appends the user's plugin crates.

use hzksh_api::Plugin;

/// Built-in plugins, in load order.
pub fn bundled_plugins() -> Vec<Box<dyn Plugin>> {
    vec![
        Box::new(hzksh_seg_context::plugin()),
        Box::new(hzksh_seg_status::plugin()),
        Box::new(hzksh_seg_duration::plugin()),
        Box::new(hzksh_seg_jobs::plugin()),
        Box::new(hzksh_seg_time::plugin()),
        Box::new(hzksh_seg_git::GitStatus),
        Box::new(hzksh_plugin_git::Git),
        Box::new(hzksh_plugin_extract::Extract),
        Box::new(hzksh_plugin_completions::Completions),
        Box::new(hzksh_plugin_z::Z),
        Box::new(hzksh_plugin_clipboard::Clipboard),
        Box::new(hzksh_plugin_fzf::Fzf),
        Box::new(hzksh_plugin_nvm::Nvm),
        Box::new(hzksh_plugin_sudo::Sudo),
        Box::new(hzksh_plugin_dirhistory::DirHistory),
        Box::new(hzksh_plugin_history::History),
        Box::new(hzksh_plugin_history_substring_search::HistorySubstringSearch),
        Box::new(hzksh_plugin_common_aliases::CommonAliases),
        Box::new(hzksh_plugin_colored_man_pages::ColoredManPages),
        Box::new(hzksh_plugin_command_not_found::CommandNotFound),
        Box::new(hzksh_seg_python::plugin()),
        Box::new(hzksh_seg_node::plugin()),
        Box::new(hzksh_seg_ts::plugin()),
        Box::new(hzksh_seg_bun::plugin()),
        Box::new(hzksh_seg_rust::plugin()),
        Box::new(hzksh_seg_go::plugin()),
        Box::new(hzksh_seg_php::plugin()),
        Box::new(hzksh_seg_java::plugin()),
        Box::new(hzksh_seg_dotnet::plugin()),
        Box::new(hzksh_seg_ruby::plugin()),
        Box::new(hzksh_seg_lua::plugin()),
        Box::new(hzksh_seg_perl::plugin()),
        Box::new(hzksh_seg_scala::plugin()),
        Box::new(hzksh_seg_haskell::plugin()),
        Box::new(hzksh_seg_flutter::plugin()),
        Box::new(hzksh_seg_laravel::plugin()),
        Box::new(hzksh_seg_package::plugin()),
        Box::new(hzksh_seg_aws::plugin()),
        Box::new(hzksh_seg_kube::plugin()),
        Box::new(hzksh_seg_gcloud::plugin()),
    ]
}
