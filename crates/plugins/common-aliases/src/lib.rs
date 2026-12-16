//! `common-aliases`: short `ls` variants and other everyday aliases.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_api::{Plugin, PluginConfig, PluginError, Registry};

/// Global (`alias -g`) and suffix (`alias -s`) aliases are left out:
/// hzksh has neither.
const COMMON: &[(&str, &str)] = &[
    ("ls", "ls --color=auto"),
    ("l", "ls -lFh"),
    ("la", "ls -lAFh"),
    ("lr", "ls -tRFh"),
    ("lt", "ls -ltFh"),
    ("ll", "ls -l"),
    ("ldot", "ls -ld .*"),
    ("lS", "ls -1FSsh"),
    ("lart", "ls -1Fcart"),
    ("lrt", "ls -1Fcrt"),
    ("lsr", "ls -lARFh"),
    ("lsn", "ls -1"),
    ("hzkshrc", "${EDITOR:-vi} ~/.hzkshrc"),
    ("grep", "grep --color"),
    (
        "sgrep",
        "grep -R -n -H -C 5 --exclude-dir=.git --exclude-dir=.svn --exclude-dir=CVS",
    ),
    ("t", "tail -f"),
    ("dud", "du -d 1 -h"),
    ("ff", "find . -type f -name"),
    ("h", "history"),
    ("hgrep", "history 100000 | grep"),
    ("help", "man"),
    ("p", "ps -f"),
    ("sortnr", "sort -n -r"),
    ("unexport", "unset"),
    ("rm", "rm -i"),
    ("cp", "cp -i"),
    ("mv", "mv -i"),
];

/// Defined only when the command of the same name is not installed.
const UNLESS_INSTALLED: &[(&str, &str)] = &[("duf", "du -sh *"), ("fd", "find . -type d -name")];

fn installed(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .filter(|dir| !hzksh_api::is_windows_mount(dir))
        .any(|dir| dir.join(name).is_file())
}

pub struct CommonAliases;

impl Plugin for CommonAliases {
    fn name(&self) -> &'static str {
        "common-aliases"
    }
    fn init(&self, registry: &mut Registry, _: &PluginConfig) -> Result<(), PluginError> {
        for (name, value) in COMMON {
            registry.alias(name, value);
        }
        for (name, value) in UNLESS_INSTALLED {
            if !installed(name) {
                registry.alias(name, value);
            }
        }
        Ok(())
    }
}
