//! Interactive loop.

use std::io::{BufRead, Write};

use crate::exec::run_line;
use crate::shell::Shell;

/// Prints finished background jobs, as zsh does before a prompt.
pub fn notify_jobs(shell: &mut Shell) {
    shell.jobs.poll();
    for line in shell.jobs.take_finished() {
        eprintln!("{line}");
    }
}

/// shortcut: plain stdin loop until the line editor lands (step 6).
pub fn run(shell: &mut Shell, interactive: bool) -> i32 {
    let stdin = std::io::stdin();
    let mut line = String::new();
    loop {
        notify_jobs(shell);
        if interactive {
            print!("❯ ");
            let _ = std::io::stdout().flush();
        }
        line.clear();
        match stdin.lock().read_line(&mut line) {
            Ok(0) | Err(_) => return shell.last_status,
            Ok(_) => {}
        }
        run_line(shell, &line);
        if let Some(status) = shell.exit_requested {
            return status;
        }
    }
}
