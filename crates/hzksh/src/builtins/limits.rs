//! `umask` and `ulimit`: limits the shell passes on to what it runs.

use std::io::Write;

use nix::sys::resource::{RLIM_INFINITY, Resource, getrlimit, rlim_t, setrlimit};
use nix::sys::stat::{Mode, umask as set_umask};

use super::io_error;
use crate::ShellError;
use crate::exec::redirect::StdIo;
use crate::shell::Shell;

const UMASK_BAD_MODE: &str = "UMASK_BAD_MODE";
const ULIMIT_BAD_OPTION: &str = "ULIMIT_BAD_OPTION";
const ULIMIT_FAILED: &str = "ULIMIT_FAILED";

const PERMISSIONS: u32 = 0o777;

/// The process umask. On Linux it is read from /proc without changing it:
/// setting it to 0 and back, the only portable way, lets a file another
/// thread creates in between come out world-writable, and `$(...)` asks
/// for it on every substitution.
pub(crate) fn current_umask() -> u32 {
    #[cfg(target_os = "linux")]
    if let Some(mask) = std::fs::read_to_string("/proc/thread-self/status")
        .or_else(|_| std::fs::read_to_string("/proc/self/status"))
        .ok()
        .as_deref()
        .and_then(umask_in_status)
    {
        return mask;
    }
    let mask = set_umask(Mode::empty());
    set_umask(mask);
    // u32 on Linux, u16 on macOS.
    #[allow(clippy::useless_conversion)]
    u32::from(mask.bits())
}

/// The `Umask:` line of /proc/<pid>/status, in octal.
#[cfg(target_os = "linux")]
fn umask_in_status(status: &str) -> Option<u32> {
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("Umask:"))?;
    u32::from_str_radix(value.trim(), 8).ok()
}

/// `u=rwx,g=rx,o=` for the permissions a mask leaves allowed.
fn symbolic(mask: u32) -> String {
    let allowed = !mask & PERMISSIONS;
    let who = [('u', 6), ('g', 3), ('o', 0)];
    let parts: Vec<String> = who
        .iter()
        .map(|(name, shift)| {
            let bits = (allowed >> shift) & 0o7;
            let perms: String = [(4, 'r'), (2, 'w'), (1, 'x')]
                .iter()
                .filter(|(bit, _)| bits & bit != 0)
                .map(|(_, c)| *c)
                .collect();
            format!("{name}={perms}")
        })
        .collect();
    parts.join(",")
}

/// Applies `u=rwx,g-w,a+r`-style clauses to a mask.
fn apply_symbolic(mask: u32, text: &str) -> Option<u32> {
    let mut allowed = !mask & PERMISSIONS;
    for clause in text.split(',') {
        let op_at = clause.find(['=', '+', '-'])?;
        let (who, rest) = clause.split_at(op_at);
        let (op, perms) = rest.split_at(1);
        let mut who_bits = 0;
        for c in who.chars() {
            who_bits |= match c {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                'a' => 0o777,
                _ => return None,
            };
        }
        if who.is_empty() {
            who_bits = 0o777;
        }
        let mut perm_bits = 0;
        for c in perms.chars() {
            perm_bits |= match c {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                _ => return None,
            };
        }
        let bits = who_bits & perm_bits;
        allowed = match op {
            "=" => (allowed & !who_bits) | bits,
            "+" => allowed | bits,
            _ => allowed & !bits,
        };
    }
    Some(!allowed & PERMISSIONS)
}

/// `umask [-S] [mode]`: shows the file-creation mask (octal, or symbolic
/// with `-S`) or sets it from `022` or `u=rwx,g=rx,o=`.
pub fn umask(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let symbolic_output = args.get(1).is_some_and(|flag| flag == "-S");
    let operand = args[1..].iter().find(|arg| *arg != "-S");
    let Some(mode) = operand else {
        let mask = current_umask();
        let shown = match symbolic_output {
            true => symbolic(mask),
            false => format!("{mask:04o}"),
        };
        writeln!(io.stdout, "{shown}").map_err(io_error)?;
        return Ok(0);
    };
    let bad = || ShellError::new(UMASK_BAD_MODE, format!("umask: {mode}: invalid mode"));
    let mask = match mode.chars().all(|c| c.is_digit(8)) {
        true => u32::from_str_radix(mode, 8)
            .ok()
            .filter(|m| *m <= PERMISSIONS),
        false => apply_symbolic(current_umask(), mode),
    }
    .ok_or_else(bad)?;
    restore_umask(mask);
    Ok(0)
}

/// Sets the process mask; also puts it back after a `$(...)`.
pub(crate) fn restore_umask(mask: u32) {
    set_umask(Mode::from_bits_truncate(mask as nix::libc::mode_t));
}

/// A resource `ulimit` knows: flag, description, unit in bytes (1 for
/// counts and seconds).
struct Limit {
    flag: char,
    label: &'static str,
    resource: Resource,
    unit: rlim_t,
}

/// The limits `ulimit` knows; macOS lacks the locked-memory, resident-size
/// and process limits.
const LIMITS: &[Limit] = &[
    Limit {
        flag: 'c',
        label: "core file size (kbytes)",
        resource: Resource::RLIMIT_CORE,
        unit: 1024,
    },
    Limit {
        flag: 'd',
        label: "data seg size (kbytes)",
        resource: Resource::RLIMIT_DATA,
        unit: 1024,
    },
    Limit {
        flag: 'f',
        label: "file size (kbytes)",
        resource: Resource::RLIMIT_FSIZE,
        unit: 1024,
    },
    #[cfg(target_os = "linux")]
    Limit {
        flag: 'l',
        label: "max locked memory (kbytes)",
        resource: Resource::RLIMIT_MEMLOCK,
        unit: 1024,
    },
    #[cfg(target_os = "linux")]
    Limit {
        flag: 'm',
        label: "max memory size (kbytes)",
        resource: Resource::RLIMIT_RSS,
        unit: 1024,
    },
    Limit {
        flag: 'n',
        label: "open files",
        resource: Resource::RLIMIT_NOFILE,
        unit: 1,
    },
    Limit {
        flag: 's',
        label: "stack size (kbytes)",
        resource: Resource::RLIMIT_STACK,
        unit: 1024,
    },
    Limit {
        flag: 't',
        label: "cpu time (seconds)",
        resource: Resource::RLIMIT_CPU,
        unit: 1,
    },
    #[cfg(target_os = "linux")]
    Limit {
        flag: 'u',
        label: "max user processes",
        resource: Resource::RLIMIT_NPROC,
        unit: 1,
    },
    Limit {
        flag: 'v',
        label: "virtual memory (kbytes)",
        resource: Resource::RLIMIT_AS,
        unit: 1024,
    },
];

fn shown(value: rlim_t, unit: rlim_t) -> String {
    match value == RLIM_INFINITY {
        true => "unlimited".to_owned(),
        false => (value / unit).to_string(),
    }
}

fn read_limit(limit: &Limit) -> Result<(rlim_t, rlim_t), ShellError> {
    getrlimit(limit.resource)
        .map_err(|errno| ShellError::new(ULIMIT_FAILED, format!("ulimit: {}", errno.desc())))
}

/// `ulimit [-SH] [-a | -cdflmnstuv] [value]`: shows or sets a resource
/// limit (the soft one by default when showing, both when setting).
pub fn ulimit(_: &mut Shell, args: &[String], io: &mut StdIo) -> Result<i32, ShellError> {
    let (mut soft, mut hard, mut all) = (false, false, false);
    let mut flag = 'f';
    let mut value = None;
    for arg in &args[1..] {
        let Some(flags) = arg.strip_prefix('-').filter(|f| !f.is_empty()) else {
            value = Some(arg.as_str());
            continue;
        };
        for c in flags.chars() {
            match c {
                'S' => soft = true,
                'H' => hard = true,
                'a' => all = true,
                other if LIMITS.iter().any(|limit| limit.flag == other) => flag = other,
                other => {
                    let message = format!("ulimit: -{other}: unsupported option");
                    return Err(ShellError::new(ULIMIT_BAD_OPTION, message));
                }
            }
        }
    }
    let pick = |(soft_value, hard_value): (rlim_t, rlim_t)| {
        if hard && !soft {
            hard_value
        } else {
            soft_value
        }
    };
    if all {
        for limit in LIMITS {
            let current = pick(read_limit(limit)?);
            writeln!(
                io.stdout,
                "{:<28}(-{}) {}",
                limit.label,
                limit.flag,
                shown(current, limit.unit)
            )
            .map_err(io_error)?;
        }
        return Ok(0);
    }
    let Some(limit) = LIMITS.iter().find(|limit| limit.flag == flag) else {
        return Ok(1);
    };
    let (soft_value, hard_value) = read_limit(limit)?;
    let Some(text) = value else {
        writeln!(
            io.stdout,
            "{}",
            shown(pick((soft_value, hard_value)), limit.unit)
        )
        .map_err(io_error)?;
        return Ok(0);
    };
    let bad = || ShellError::new(ULIMIT_BAD_OPTION, format!("ulimit: {text}: invalid number"));
    let new = match text {
        "unlimited" => RLIM_INFINITY,
        "hard" => hard_value,
        "soft" => soft_value,
        number => number
            .parse::<rlim_t>()
            .map_err(|_| bad())?
            .saturating_mul(limit.unit),
    };
    // Neither -S nor -H: both change.
    let both = soft == hard;
    let next_soft = if soft || both { new } else { soft_value };
    let next_hard = if hard || both { new } else { hard_value };
    setrlimit(limit.resource, next_soft, next_hard)
        .map_err(|errno| ShellError::new(ULIMIT_FAILED, format!("ulimit: {}", errno.desc())))?;
    Ok(0)
}

#[cfg(all(test, target_os = "linux"))]
mod umask_tests {
    use super::*;

    #[test]
    fn reading_the_umask_leaves_it_alone() {
        assert_eq!(
            umask_in_status("Name:\tx\nUmask:\t0027\nState:\tR\n"),
            Some(0o027)
        );
        assert_eq!(umask_in_status("Name:\tx\n"), None);
        // Another thread watches the mask while this one reads it many
        // times: with the old set-and-restore it saw 0 at some point.
        let before = current_umask();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watcher = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                let mut zero = false;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let status = std::fs::read_to_string("/proc/self/status").unwrap();
                    zero |= umask_in_status(&status) == Some(0) && before != 0;
                }
                zero
            })
        };
        for _ in 0..20_000 {
            assert_eq!(current_umask(), before);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(!watcher.join().unwrap(), "the mask was 0 for a moment");
    }
}
