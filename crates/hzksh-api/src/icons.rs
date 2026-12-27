//! Named icons. A segment draws the Nerd Font glyph from here (for example
//! [`GIT_STAGED`]); the shell swaps it for the user's `[icons]` override, or
//! for the Unicode or ASCII version when the terminal has no Nerd Font.

/// One icon in its three forms. An empty form means "nothing" in that mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Icon {
    /// Name used in `[icons]` of `config.toml`.
    pub name: &'static str,
    /// Nerd Font glyph (one character).
    pub nerd: &'static str,
    /// Without a Nerd Font.
    pub unicode: &'static str,
    /// ASCII only.
    pub ascii: &'static str,
    /// What it marks, for `hzksh icons`.
    pub about: &'static str,
}

macro_rules! icons {
    ($($konst:ident $name:literal $nerd:literal $unicode:literal $ascii:literal $about:literal;)*) => {
        $(
            #[doc = $about]
            pub const $konst: &str = $nerd;
        )*
        /// Every named icon.
        pub const ICONS: &[Icon] = &[$(Icon {
            name: $name,
            nerd: $nerd,
            unicode: $unicode,
            ascii: $ascii,
            about: $about,
        }),*];
    };
}

icons! {
    GIT_BRANCH    "git_branch"    "\u{f126}" ""  ""     "git branch";
    GIT_BEHIND    "git_behind"    "\u{f433}" "⇣" "v"    "git commits to pull";
    GIT_AHEAD     "git_ahead"     "\u{f431}" "⇡" "^"    "git commits to push";
    GIT_STASH     "git_stash"     "\u{f51e}" "*" "*"    "git stashes";
    GIT_CONFLICT  "git_conflict"  "\u{f421}" "~" "~"    "git files in conflict";
    GIT_STAGED    "git_staged"    "\u{f457}" "+" "+"    "git files staged";
    GIT_MODIFIED  "git_modified"  "\u{f459}" "!" "!"    "git files modified, not staged";
    GIT_UNTRACKED "git_untracked" "\u{f420}" "?" "?"    "git files not tracked";
    GIT_WORKTREE  "git_worktree"  "\u{f1bb}" "⎇" "wt:" "git linked worktree";
    DIR_HOME      "dir_home"      "\u{f015}" ""  ""     "the home directory";
    DIR_REPO      "dir_repo"      "\u{f401}" ""  ""     "root of a git repository";
    DIR_ROOT      "dir_root"      "\u{f0a0}" ""  ""     "the / directory";
    DIR_LOCKED    "dir_locked"    "\u{f023}" "∅" "(ro)" "directory you cannot write to";
    STATUS_ERROR  "status_error"  "\u{f00d}" "✘" "x"    "exit status of a failed command";
    DURATION      "duration"      "\u{f252}" ""  ""     "how long the last command took";
    JOBS          "jobs"          "\u{f013}" "&" "&"    "jobs in the background";
    KIND_COMMAND  "kind_command"  "\u{f018d}" "" ""     "completion: a program";
    KIND_BUILTIN  "kind_builtin"  "\u{f1323}" "" ""     "completion: a builtin";
    KIND_ALIAS    "kind_alias"    "\u{f0339}" "" ""     "completion: an alias";
    KIND_FUNCTION "kind_function" "\u{f0295}" "" ""     "completion: a function";
    KIND_PLUGIN   "kind_plugin"   "\u{f492}"  "" ""     "completion: a plugin command";
    KIND_VARIABLE "kind_variable" "\u{f0ae7}" "" ""     "completion: a variable";
    KIND_BRANCH   "kind_branch"   "\u{f418}"  "" ""     "completion: a git branch";
    KIND_TAG      "kind_tag"      "\u{f412}"  "" ""     "completion: a git tag";
    KIND_REMOTE   "kind_remote"   "\u{f0163}" "" ""     "completion: a git remote";
    KIND_HOST     "kind_host"     "\u{f048b}" "" ""     "completion: an ssh host";
    KIND_PROCESS  "kind_process"  "\u{f4bc}"  "" ""     "completion: a process";
    KIND_SCRIPT   "kind_script"   "\u{f06f7}" "" ""     "completion: a package.json script";
    KIND_TARGET   "kind_target"   "\u{e673}"  "" ""     "completion: a make target";
    MSG_OK        "msg_ok"        "\u{f42e}"  "✓" "ok"  "a step or check that worked";
    MSG_FAIL      "msg_fail"      "\u{f467}"  "✗" "x"   "a step or check that failed";
    MSG_WARN      "msg_warn"      "\u{f0028}" "!" "!"   "a check to look at";
    MSG_ERROR     "msg_error"     "\u{f0159}" "" ""     "before error messages";
    MSG_HINT      "msg_hint"      "\u{f400}"  "" ""     "before tips";
    JOB_RUNNING   "job_running"   "\u{f040a}" "" ""     "jobs: running";
    JOB_SUSPENDED "job_suspended" "\u{f03e4}" "" ""     "jobs: suspended";
    JOB_DONE      "job_done"      "\u{f023c}" "" ""     "jobs: finished";
    FOLDER        "folder"        "\u{f07b}"  "" ""     "directories in dirs and z";
}

/// The icon called `name`.
pub fn find(name: &str) -> Option<&'static Icon> {
    ICONS.iter().find(|icon| icon.name == name)
}

/// The icon whose Nerd Font glyph is `glyph`.
pub fn by_glyph(glyph: char) -> Option<&'static Icon> {
    ICONS.iter().find(|icon| icon.nerd.starts_with(glyph))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_glyphs_are_unique_and_single_characters() {
        for (at, icon) in ICONS.iter().enumerate() {
            assert_eq!(icon.nerd.chars().count(), 1, "{}", icon.name);
            for other in &ICONS[at + 1..] {
                assert_ne!(icon.name, other.name);
                assert_ne!(icon.nerd, other.nerd, "{} and {}", icon.name, other.name);
            }
            assert!(icon.ascii.is_ascii(), "{}", icon.name);
        }
        assert_eq!(find("git_staged").map(|i| i.unicode), Some("+"));
        assert_eq!(by_glyph('\u{f459}').map(|i| i.name), Some("git_modified"));
    }
}
