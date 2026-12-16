//! `jobs`, `fg`, `bg`.

use std::io::Write;

use super::io_error;
use crate::ShellError;
use crate::exec::jobs::{self, STATUS_STOPPED, format_job};
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const JOB_CONTROL_DISABLED: &str = "JOB_CONTROL_DISABLED";

fn spec(args: &[String]) -> Option<&str> {
    args.get(1).map(String::as_str)
}

pub fn jobs(shell: &mut Shell, _: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let color = io.tty && shell.var("NO_COLOR").is_none();
    for job in &shell.jobs.jobs {
        writeln!(io.stdout, "{}", format_job(job, color)).map_err(io_error)?;
    }
    Ok(0)
}

/// Resumes a job in the foreground and waits for it.
pub fn fg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let index = shell.jobs.find(spec(args))?;
    let Some(control) = &shell.job_control else {
        return Err(ShellError::new(
            JOB_CONTROL_DISABLED,
            "fg: no job control in this shell",
        ));
    };
    let mut job = shell.jobs.jobs.remove(index);
    writeln!(io.stderr, "[{}]  continued  {}", job.id, job.text).map_err(io_error)?;
    control.give_terminal(job.pgid);
    let resumed = jobs::continue_job(&mut job);
    if resumed.is_ok() {
        jobs::wait_job(&mut job);
    }
    control.reclaim_terminal();
    resumed?;
    if job.is_stopped() {
        writeln!(io.stderr, "\n[{}]  suspended  {}", job.id, job.text).map_err(io_error)?;
        shell.jobs.jobs.push(job);
        return Ok(STATUS_STOPPED);
    }
    Ok(job.status())
}

/// Resumes a stopped job in the background.
pub fn bg(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    shell.jobs.poll();
    let index = shell.jobs.find(spec(args))?;
    let job = &mut shell.jobs.jobs[index];
    jobs::continue_job(job)?;
    writeln!(io.stderr, "[{}]  continued  {}", job.id, job.text).map_err(io_error)?;
    Ok(0)
}
