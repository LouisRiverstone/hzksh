//! `hzksh tour`: a five-minute lesson in a practice shell. It runs in a
//! temporary folder with a history of its own (so suggestions and Ctrl+R
//! have something to show and the user's history stays as it was), and
//! `next` prints each step. Leaving removes the folder.

use std::path::{Path, PathBuf};

use reedline::{History, HistoryItem, SqliteBackedHistory};

use crate::ShellError;
use crate::i18n::tr;

const TOUR_IO: &str = "TOUR_IO";

/// The steps, line by line; each line is translated on its own.
const STEPS: [&[&str]; 7] = [
    &[
        "Suggestions",
        "Type: git st",
        "The gray text after the cursor comes from the history. Right arrow takes it; or keep typing.",
    ],
    &[
        "Tab",
        "Type: cd pro and press Tab. It completes to projects/.",
        "Press Tab again to list what is inside: arrows move, Enter picks.",
    ],
    &[
        "Searching the history",
        "Press Ctrl+R and type: deploy",
        "Every command with that word shows up, newest first. Enter puts it in the line.",
    ],
    &[
        "Abbreviations",
        "Type gco and a space: it becomes git checkout, in place, so you see what will run.",
        "Make your own with: abbr NAME 'TEXT'",
    ],
    &[
        "Jumping to folders",
        "Run: cd projects/api/src and then: cd /",
        "Now run: z api. It takes you back: z remembers the folders you use.",
    ],
    &[
        "Finding the rest",
        "Press Alt+P: everything the shell does, searched as you type.",
        "Alt+H on a command shows its help; explain LINE says what each part of a line does.",
    ],
    &[
        "Your prompt",
        "hzksh configure picks the prompt's look step by step; hzksh theme list shows the themes.",
        "That is the tour. Type exit to leave; the practice folder goes away.",
    ],
];

/// Commands the practice history starts with.
const HISTORY: [&str; 6] = [
    "ls -la",
    "git status",
    "./deploy.sh staging",
    "cd projects/web",
    "./deploy.sh production --dry-run",
    "git log --oneline -5",
];

fn io(path: &Path) -> impl Fn(std::io::Error) -> ShellError + use<> {
    let shown = path.display().to_string();
    move |error| ShellError::new(TOUR_IO, format!("{shown}: {error}"))
}

/// Prints step `number` (from 1); `false` past the last one.
fn print_step(number: usize) -> bool {
    let Some(lines) = number.checked_sub(1).and_then(|index| STEPS.get(index)) else {
        return false;
    };
    let total = STEPS.len();
    let (bold, muted, reset) = match crate::error::stderr_color() {
        true => (
            "\x1b[1m",
            format!("\x1b[{}m", crate::theme::current_theme().muted.sgr()),
            "\x1b[0m",
        ),
        false => ("", String::new(), ""),
    };
    println!();
    println!("{bold}{number}/{total}  {}{reset}", tr(lines[0]));
    for line in &lines[1..] {
        println!("     {}", tr(line));
    }
    println!(
        "     {muted}{}{reset}",
        tr("next: the next step · exit: leave the tour")
    );
    true
}

/// The practice folder: a few projects, notes and a deploy script.
fn practice_folder() -> Result<PathBuf, ShellError> {
    // Private and new: the rc file written here is sourced.
    let root = crate::fsx::private_temp_dir("hzksh-tour").map_err(io(&std::env::temp_dir()))?;
    let error = io(&root);
    for dir in ["projects/api/src", "projects/web", ".data/hzksh"] {
        std::fs::create_dir_all(root.join(dir)).map_err(&error)?;
    }
    std::fs::write(root.join("notes.txt"), "remember: ship on friday\n").map_err(&error)?;
    let deploy = root.join("deploy.sh");
    std::fs::write(&deploy, "#!/bin/sh\necho \"deploying to ${1:-nowhere}\"\n").map_err(&error)?;
    std::fs::set_permissions(&deploy, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .map_err(&error)?;
    std::fs::write(root.join("projects/api/src/main.rs"), "fn main() {}\n").map_err(&error)?;
    let history_file = root.join(".data/hzksh/history.db");
    let mut history = SqliteBackedHistory::with_file(history_file.clone(), None, None)
        .map_err(|why| ShellError::new(TOUR_IO, format!("{}: {why}", history_file.display())))?;
    // Each with a start an hour ago: a session sees what ran before it
    // opened, and only entries that say when they ran.
    let earlier = reedline::HistoryTimestamp::now().to_millis() - 3_600_000;
    for (minute, command) in HISTORY.into_iter().enumerate() {
        let mut item = HistoryItem::from_command_line(command);
        item.cwd = Some(root.to_string_lossy().into_owned());
        item.exit_status = Some(0);
        let at = earlier + i64::try_from(minute).unwrap_or(0) * 60_000;
        item.start_timestamp = Some(reedline::HistoryTimestamp::from_millis(at));
        history.save(item).map_err(|why| {
            ShellError::new(TOUR_IO, format!("{}: {why}", history_file.display()))
        })?;
    }
    let rc = format!(
        "abbr gco 'git checkout'\nTOUR_STEP=1\nnext() {{ TOUR_STEP=$((TOUR_STEP+1)); {exe} tour --step $TOUR_STEP; }}\n{exe} tour --step 1\n",
        exe = crate::builtins::quote(&std::env::current_exe().map_err(&error)?.to_string_lossy()),
    );
    std::fs::write(root.join(".tourrc"), rc).map_err(&error)?;
    Ok(root)
}

pub fn run(args: &[String]) -> Result<(), ShellError> {
    if let [flag, number] = args
        && flag == "--step"
    {
        let number: usize = number.parse().unwrap_or(0);
        if !print_step(number) {
            println!("{}", tr("That was the last step. Type exit to leave."));
        }
        return Ok(());
    }
    if !args.is_empty() {
        return Err(ShellError::new("USAGE", "usage: hzksh tour"));
    }
    let root = practice_folder()?;
    let exe = std::env::current_exe().map_err(io(&root))?;
    let status = std::process::Command::new(exe)
        .arg("--rcfile")
        .arg(root.join(".tourrc"))
        .current_dir(&root)
        .env("XDG_DATA_HOME", root.join(".data"))
        .env("PWD", &root)
        .status();
    let _ = std::fs::remove_dir_all(&root);
    status.map_err(io(&root))?;
    println!(
        "{}",
        tr("The practice folder is gone. hzksh tour runs the lesson again.")
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stop_after_the_last() {
        assert!(print_step(1));
        assert!(print_step(STEPS.len()));
        assert!(!print_step(STEPS.len() + 1));
        assert!(!print_step(0));
    }

    #[test]
    fn each_practice_folder_is_new_and_private() {
        use std::os::unix::fs::PermissionsExt;
        let (a, b) = (practice_folder().unwrap(), practice_folder().unwrap());
        assert_ne!(a, b);
        let mode = std::fs::metadata(&a).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        std::fs::remove_dir_all(a).unwrap();
        std::fs::remove_dir_all(b).unwrap();
    }
}
