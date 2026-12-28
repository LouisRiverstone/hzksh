//! A tip a day: at the first prompt of the day, one muted line about
//! something the shell does that the history shows was never used. A tip
//! is never shown twice. `hzksh tips` lists them all; `[ui] tips = false`
//! turns them off.

use std::path::{Path, PathBuf};

use crate::shell::Shell;

/// One tip: its name, the command whose use makes it pointless (`None`
/// for keys, which the history cannot show), a command the history must
/// hold for it to matter, and its text.
pub struct Tip {
    pub id: &'static str,
    pub used_by: Option<&'static str>,
    pub needs: Option<&'static str>,
    pub text: &'static str,
}

pub const TIPS: &[Tip] = &[
    Tip {
        id: "z",
        used_by: Some("z"),
        needs: Some("cd"),
        text: "`z proj` jumps to the folder you visit most whose path matches proj",
    },
    Tip {
        id: "palette",
        used_by: None,
        needs: None,
        text: "Alt+P searches everything the shell does, and shows each key",
    },
    Tip {
        id: "snip",
        used_by: Some("snip"),
        needs: None,
        text: "`snip add` keeps a command with blanks to fill, and Alt+S picks one",
    },
    Tip {
        id: "calc",
        used_by: Some("="),
        needs: None,
        text: "a line that starts with = is a calculation: `= 5 km in mi`, `= now + 90d`",
    },
    Tip {
        id: "task",
        used_by: Some("t"),
        needs: Some("npm"),
        text: "`t` picks a task of the project (package.json, Makefile, justfile) and runs it from the root",
    },
    Tip {
        id: "make-task",
        used_by: Some("t"),
        needs: Some("make"),
        text: "`t` picks a Makefile target and runs it from the project root",
    },
    Tip {
        id: "each",
        used_by: Some("each"),
        needs: Some("for"),
        text: "`each -j4 'cmd {}' *.png` runs a command for many files in parallel",
    },
    Tip {
        id: "onchange",
        used_by: Some("onchange"),
        needs: None,
        text: "`onchange -- cargo test` runs a command again whenever a file changes",
    },
    Tip {
        id: "fix",
        used_by: Some("fix"),
        needs: None,
        text: "`fix` runs the last command that failed again, corrected (a typo, a missing sudo)",
    },
    Tip {
        id: "explain",
        used_by: Some("explain"),
        needs: None,
        text: "`explain tar -xzf` says what each option does, from the man page",
    },
    Tip {
        id: "mark",
        used_by: Some("mark"),
        needs: Some("cd"),
        text: "`mark work` names this folder; `cd @work` goes back to it",
    },
    Tip {
        id: "gsw",
        used_by: Some("gsw"),
        needs: Some("git"),
        text: "`gsw` picks a branch, newest first; `gadd` picks files to stage with their diff",
    },
    Tip {
        id: "port",
        used_by: Some("port"),
        needs: None,
        text: "`port 3000` shows what holds a port and can stop it",
    },
    Tip {
        id: "serve",
        used_by: Some("serve"),
        needs: None,
        text: "`serve` shares this folder on the network, with a QR code for the phone",
    },
    Tip {
        id: "note",
        used_by: Some("note"),
        needs: None,
        text: "`note TEXT` keeps a note for this project; it shows when you come back",
    },
    Tip {
        id: "cliphist",
        used_by: Some("cliphist"),
        needs: None,
        text: "`cliphist` brings back what the shell copied before; Alt+Shift+V puts it in the line",
    },
    Tip {
        id: "dsh",
        used_by: Some("dsh"),
        needs: Some("docker"),
        text: "`dsh` picks a running container and opens a shell in it",
    },
    Tip {
        id: "kctx",
        used_by: Some("kctx"),
        needs: Some("kubectl"),
        text: "`kctx` and `kns` pick the kubectl context and namespace",
    },
    Tip {
        id: "alt-dot",
        used_by: None,
        needs: None,
        text: "Alt+. puts the last argument of the previous command in the line",
    },
    Tip {
        id: "esc-esc",
        used_by: None,
        needs: None,
        text: "Esc Esc puts sudo in front of the line, or takes it away",
    },
    Tip {
        id: "alt-h",
        used_by: None,
        needs: None,
        text: "Alt+H shows the help of the command being typed",
    },
];

/// The first word of each command line, as typed.
fn programs(history: &[String]) -> std::collections::HashSet<String> {
    history
        .iter()
        .filter_map(|line| {
            let first = line.split_whitespace().next()?;
            // `=5` and `= 5` are both the calculator.
            Some(match first.starts_with('=') {
                true => "=".to_owned(),
                false => first.to_owned(),
            })
        })
        .collect()
}

/// The tip to show: the first not shown yet, not used and that matters.
pub fn pick<'a>(history: &[String], shown: &[String]) -> Option<&'a Tip> {
    let used = programs(history);
    TIPS.iter().find(|tip| {
        !shown.iter().any(|id| id == tip.id)
            && tip.used_by.is_none_or(|command| !used.contains(command))
            && tip.needs.is_none_or(|command| used.contains(command))
    })
}

fn state_file(shell: &Shell) -> Option<PathBuf> {
    hzksh_api::paths::data_home(&|name| shell.var(name)).map(|data| data.join("hzksh").join("tips"))
}

/// The file: the day of the last tip, then the tips shown, one per line.
fn read_state(file: &Path) -> (String, Vec<String>) {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    let mut lines = text.lines();
    let day = lines.next().unwrap_or_default().to_owned();
    (day, lines.map(str::to_owned).collect())
}

/// Today as `YYYY-MM-DD`, local.
fn today() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    let mut tm: nix::libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: localtime_r fills the tm it is given and keeps nothing.
    let done = unsafe { nix::libc::localtime_r(&now, &mut tm) };
    let offset = match done.is_null() {
        true => 0,
        false => tm.tm_gmtoff,
    };
    let (year, month, day) = crate::quantity::civil_from_days((now + offset).div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn enabled(shell: &Shell) -> bool {
    shell
        .config
        .section("ui")
        .and_then(|ui| ui.get("tips"))
        .and_then(toml::Value::as_bool)
        .unwrap_or(true)
}

/// At the start of an interactive session: today's tip, once a day. The
/// state file is read first, so the history is only read once a day.
pub fn of_the_day(shell: &Shell) {
    if !enabled(shell)
        || crate::ui::screen_reader(&shell.config)
        || crate::ai_sessions::inside_tool()
    {
        return;
    }
    let Some(file) = state_file(shell) else {
        return;
    };
    let today = today();
    let (day, mut shown) = read_state(&file);
    if day == today {
        return;
    }
    let history = shell
        .history
        .as_ref()
        .map(|history| history.commands(20_000, None))
        .unwrap_or_default();
    // A new user gets the tour, not tips.
    if history.len() < 50 {
        return;
    }
    let Some(tip) = pick(&history, &shown) else {
        return;
    };
    shown.push(tip.id.to_owned());
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(&file, format!("{today}\n{}\n", shown.join("\n")));
    let colors = crate::theme::current_theme().colors(crate::error::stderr_color());
    let line = format!("{} {}", crate::i18n::tr("tip:"), crate::i18n::tr(tip.text));
    eprintln!("{}", colors.paint(hzksh_api::ui::Role::Muted, &line));
}

/// `hzksh tips`: every tip, those already shown marked.
pub fn list(file: Option<&Path>) -> String {
    let shown = file.map(|file| read_state(file).1).unwrap_or_default();
    TIPS.iter()
        .map(|tip| {
            let mark = match shown.iter().any(|id| id == tip.id) {
                true => "✓",
                false => " ",
            };
            format!("{mark} {}\n", crate::i18n::tr(tip.text))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|line| (*line).to_owned()).collect()
    }

    #[test]
    fn the_tip_is_for_something_never_used_and_never_shown() {
        let history = lines(&["cd src", "z proj", "git status", "= 2+2"]);
        // z was used: the next one, Alt+P.
        assert_eq!(pick(&history, &[]).unwrap().id, "palette");
        let shown = lines(&["palette", "snip"]);
        // The calculator was used too; no npm, make or for in the history.
        assert_eq!(pick(&history, &shown).unwrap().id, "onchange");
        let all: Vec<String> = TIPS.iter().map(|tip| tip.id.to_owned()).collect();
        assert!(pick(&history, &all).is_none());
        // `dsh` matters only to someone who uses docker.
        let shown: Vec<String> = TIPS
            .iter()
            .filter(|tip| tip.id != "dsh")
            .map(|tip| tip.id.to_owned())
            .collect();
        assert!(pick(&history, &shown).is_none());
        assert_eq!(pick(&lines(&["docker ps"]), &shown).unwrap().id, "dsh");
    }
}
