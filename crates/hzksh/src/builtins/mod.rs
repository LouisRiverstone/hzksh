//! Commands implemented inside the shell.

mod alias;
mod ask;
mod cal;
mod chars;
mod cheat;
mod codec;
mod color;
mod complete;
mod conv;
mod core;
mod cron;
pub(crate) mod declare;
mod dirdiff;
mod dirs;
mod disks;
mod dupes;
mod each;
mod envs;
mod explain;
mod fc;
mod fix;
pub mod flow;
mod freq;
pub mod getopts;
pub mod hdiff;
mod hl;
mod http;
mod imgcat;
pub(crate) mod info;
pub mod later;
mod marks;
mod meter;
mod net;
mod new;
mod notifs;
mod nums;
mod onchange;
mod otp;
mod out;
mod pack;
pub mod pomodoro;
mod port;
mod profile;
mod proj;
mod ptree;
pub mod rename;
mod replace;
mod rx;
pub mod scratch;
mod seek;
mod serve;
mod sizes;
pub mod snip;
mod sql;
mod sshp;
mod standup;
mod stopwatch;
mod suggest;
mod svc;
mod sysinfo;
mod task;
mod tools;
pub mod trash;
mod tree;
pub mod tunnel;
pub mod undo;
mod vars;
mod waitfor;
mod whouses;
mod winpath;
pub(crate) use envs::{MASK, secret as secret_value};
pub use vars::env_diff;
pub(crate) mod limits;
mod loc;
mod logs;
pub(crate) mod options;
mod printf;
pub mod recent;
mod run;
pub mod trap;

pub use alias::cursor_mark;
pub use core::{cd, current_binary, jobs_warning, quote};
pub use options::set_option;
mod job;
pub mod test;

use std::io;

use crate::ShellError;
use crate::shell::Shell;

pub const BUILTIN_IO: &str = "BUILTIN_IO";

pub fn io_error(error: io::Error) -> ShellError {
    ShellError::new(BUILTIN_IO, error.to_string())
}

/// The first sentence of a builtin's `help`, translated (Alt+W).
pub fn summary(name: &str) -> Option<String> {
    explain::builtin_summary(name)
}

/// `(name, usage, description)` of every builtin, as `help` prints them.
pub fn help_entries() -> &'static [(&'static str, &'static str, &'static str)] {
    info::HELP
}

/// The name `help` documents a builtin under: `[` is `test`, `.` is `source`.
pub fn help_name(name: &str) -> &str {
    info::canonical(name)
}

/// Registers every core builtin.
pub fn install(shell: &mut Shell) {
    let core: [(&'static str, crate::shell::Builtin); 151] = [
        (":", core::colon),
        ("true", core::colon),
        ("false", core::falsy),
        ("cd", core::cd),
        ("take", dirs::take),
        ("fix", fix::fix),
        ("pwd", core::pwd),
        ("echo", core::echo),
        ("exit", core::exit),
        ("export", core::export),
        ("unset", core::unset),
        ("type", core::type_of),
        ("rehash", core::rehash),
        ("reload", core::reload),
        ("alias", alias::alias),
        ("unalias", alias::unalias),
        ("abbr", alias::abbr),
        ("bind", alias::bind),
        ("test", test::test),
        ("[", test::test),
        ("source", crate::rc::source),
        (".", crate::rc::source),
        ("jobs", job::jobs),
        ("fg", job::fg),
        ("bg", job::bg),
        ("return", flow::return_),
        ("break", flow::break_),
        ("continue", flow::continue_),
        ("local", flow::local),
        ("shift", flow::shift),
        ("read", flow::read),
        ("mapfile", flow::mapfile),
        ("readarray", flow::mapfile),
        ("set", options::set),
        ("shopt", options::shopt),
        ("printf", printf::printf),
        ("let", printf::let_),
        ("trap", trap::trap),
        ("eval", run::eval),
        ("exec", run::exec),
        ("command", run::command),
        ("builtin", run::builtin),
        ("enable", run::enable),
        ("suspend", run::suspend),
        ("hash", run::hash),
        ("wait", job::wait),
        ("kill", job::kill),
        ("disown", job::disown),
        ("pushd", dirs::pushd),
        ("popd", dirs::popd),
        ("dirs", dirs::dirs),
        ("declare", declare::declare),
        ("typeset", declare::declare),
        ("readonly", declare::readonly),
        ("getopts", getopts::getopts),
        ("umask", limits::umask),
        ("ulimit", limits::ulimit),
        ("fc", fc::fc),
        ("help", info::help),
        ("caller", info::caller),
        ("times", info::times),
        ("snip", snip::snip),
        ("cheat", cheat::cheat),
        ("recent", recent::recent),
        ("profile", profile::profile),
        ("present", crate::present::present),
        ("explain", explain::explain),
        ("mark", marks::mark),
        ("marks", marks::list),
        ("unmark", marks::unmark),
        ("port", port::port),
        ("ptree", ptree::ptree),
        ("whouses", whouses::whouses),
        ("logs", logs::logs),
        ("sshp", sshp::sshp),
        ("tunnel", tunnel::tunnel),
        ("remind", later::remind),
        ("later", later::later),
        ("timer", later::timer),
        ("pomodoro", pomodoro::pomodoro),
        ("notifs", notifs::notifs),
        ("stopwatch", stopwatch::stopwatch),
        ("winpath", winpath::winpath),
        ("linpath", winpath::linpath),
        ("wtsplit", winpath::wtsplit),
        ("wttab", winpath::wttab),
        ("winhost", winpath::winhost),
        ("wslenv", winpath::wslenv),
        ("out", out::out),
        ("imgcat", imgcat::imgcat),
        ("t", task::t),
        ("proj", proj::proj),
        ("standup", standup::standup),
        ("onchange", onchange::onchange),
        ("each", each::each),
        ("serve", serve::serve),
        ("http", http::http),
        ("sql", sql::sql),
        ("qr", serve::qr),
        // Run by the executor (`crate::vault::inject`); here for `type` and `help`.
        ("with", |_, _, _| {
            Err(crate::ShellError::new(
                crate::vault::WITH_USAGE,
                "usage: with NAME... -- COMMAND [ARGS...]",
            ))
        }),
        ("complete", complete::complete),
        ("compgen", complete::compgen),
        ("logout", core::logout),
        ("path", vars::path),
        ("vared", vars::vared),
        ("envs", envs::envs),
        ("trash", trash::trash),
        ("undo", undo::undo),
        ("bak", undo::bak),
        ("rename", rename::rename),
        ("pack", pack::pack),
        ("checksum", pack::checksum),
        ("uuid", pack::uuid),
        ("genpass", pack::genpass),
        ("codec", codec::codec),
        ("jwt", codec::jwt),
        ("otp", otp::otp),
        ("ts", codec::ts),
        ("meter", meter::meter),
        ("loc", loc::loc),
        ("seek", seek::seek),
        ("replace", replace::replace),
        ("hdiff", hdiff::hdiff),
        ("color", color::color),
        ("conv", conv::conv),
        ("sysinfo", sysinfo::sysinfo),
        ("disks", disks::disks),
        ("net", net::net),
        ("sizes", sizes::sizes),
        ("dupes", dupes::dupes),
        ("dirdiff", dirdiff::dirdiff),
        ("tree", tree::tree),
        ("chars", chars::chars),
        ("every", tools::every),
        ("retry", tools::retry),
        ("bench", tools::bench),
        ("waitfor", waitfor::waitfor),
        ("hl", hl::hl),
        ("freq", freq::freq),
        ("nums", nums::nums),
        ("rx", rx::rx),
        ("cal", cal::cal),
        ("svc", svc::svc),
        ("ask", ask::ask),
        ("confirm", ask::confirm),
        ("choose", ask::choose),
        ("spin", ask::spin),
        ("cron", cron::cron),
        ("new", new::new),
        ("scratch", scratch::scratch),
        ("up", scratch::up),
    ];
    shell.builtins.extend(core);
}

#[cfg(test)]
mod tests;
