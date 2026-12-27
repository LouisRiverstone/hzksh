//! `notifs`: the notices the shell showed (timer, remind, later, waitfor,
//! pomodoro and the end of a long command), newest first, with when, what
//! made each and its status. In a picker, Enter runs again the command that
//! made the notice; piped, it prints them. The last 200 are kept, by
//! `hzksh_plugin_bgnotify::history`.

use std::io::Write;

use hzksh_plugin_bgnotify::history::{self, Notice};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::i18n::tr;
use crate::shell::Shell;

const USAGE: &str = "usage: notifs [QUERY]";

/// `2026-12-27 10:42`, in local time.
fn when(at: u64) -> String {
    jiff::Timestamp::from_second(i64::try_from(at).unwrap_or(0))
        .map(|time| {
            time.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

/// One notice on a line: when, what made it, its status (`-` for none)
/// and its text.
pub fn shown(notice: &Notice, when: &str) -> String {
    let status = notice
        .status
        .map_or_else(|| "-".to_owned(), |status| status.to_string());
    format!("{when}  {:<8}  {status:>3}  {}", notice.source, notice.text)
}

pub fn notifs(shell: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    if args.get(1).is_some_and(|arg| arg.starts_with('-')) {
        return Err(ShellError::new("BUILTIN_USAGE", USAGE));
    }
    let var = |name: &str| shell.var(name);
    let mut notices = history::read(&var);
    notices.reverse();
    let lines: Vec<String> = notices
        .iter()
        .map(|notice| shown(notice, &when(notice.at)))
        .collect();
    if !crate::picker::at_terminal(io) {
        for line in &lines {
            writeln!(io.stdout, "{line}").map_err(io_error)?;
        }
        return Ok(0);
    }
    if notices.is_empty() {
        return Err(ShellError::new(
            "NOTIFS_NONE",
            tr("notifs: no notice yet").into_owned(),
        ));
    }
    let items = lines
        .iter()
        .zip(&notices)
        .map(|(line, notice)| hzksh_api::PickItem {
            value: line.clone(),
            detail: notice.command.clone(),
            tags: 0,
        })
        .collect();
    let pick = hzksh_api::Pick {
        title: "notifs".to_owned(),
        query: args[1..].join(" "),
        items,
        ..hzksh_api::Pick::default()
    };
    let Some(chosen) =
        crate::picker::run(pick, &shell.cwd).and_then(|picked| picked.into_iter().next())
    else {
        return Ok(1);
    };
    let Some(command) = lines
        .iter()
        .position(|line| *line == chosen)
        .map(|at| notices[at].command.clone())
        .filter(|command| !command.is_empty())
    else {
        return Ok(1);
    };
    io.stdout.flush().map_err(io_error)?;
    Ok(crate::exec::run_line(shell, &command))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_shows_its_source_status_and_text() {
        let mut notice = Notice::now("later", Some(2), "later 5m make", "make");
        assert_eq!(
            shown(&notice, "2026-12-27 10:42"),
            "2026-12-27 10:42  later       2  make"
        );
        notice.status = None;
        notice.source = "timer".to_owned();
        assert_eq!(
            shown(&notice, "2026-12-27 10:42"),
            "2026-12-27 10:42  timer       -  make"
        );
    }
}
