//! `time pipeline`: wall clock plus the CPU time the shell and its children
//! used, printed to stderr in `$TIMEFORMAT`.

use std::time::{Duration, Instant};

/// Printed when `TIMEFORMAT` is unset.
const DEFAULT_FORMAT: &str = "\nreal\t%3lR\nuser\t%3lU\nsys\t%3lS";
/// `time -p`.
const POSIX_FORMAT: &str = "real %2R\nuser %2U\nsys %2S";

/// CPU time used so far: user and system, the shell's and its waited-for
/// children's together.
fn cpu() -> (Duration, Duration) {
    let usage = |who| nix::sys::resource::getrusage(who).ok();
    let mut user = Duration::ZERO;
    let mut system = Duration::ZERO;
    for who in [
        nix::sys::resource::UsageWho::RUSAGE_SELF,
        nix::sys::resource::UsageWho::RUSAGE_CHILDREN,
    ] {
        let Some(usage) = usage(who) else { continue };
        let duration = |time: nix::sys::time::TimeVal| {
            Duration::new(
                time.tv_sec().max(0) as u64,
                (time.tv_usec().max(0) * 1000) as u32,
            )
        };
        user += duration(usage.user_time());
        system += duration(usage.system_time());
    }
    (user, system)
}

/// A measurement in progress.
pub struct Timer {
    wall: Instant,
    user: Duration,
    system: Duration,
}

impl Timer {
    pub fn start() -> Timer {
        let (user, system) = cpu();
        Timer {
            wall: Instant::now(),
            user,
            system,
        }
    }

    /// The report for everything since `start`, in `format` (`None`: the
    /// default; `posix`: `time -p`).
    pub fn report(&self, format: Option<&str>, posix: bool) -> String {
        let (user, system) = cpu();
        let times = Times {
            real: self.wall.elapsed(),
            user: user.saturating_sub(self.user),
            system: system.saturating_sub(self.system),
        };
        let format = match (posix, format) {
            (true, _) => POSIX_FORMAT,
            (false, Some(format)) => format,
            (false, None) => DEFAULT_FORMAT,
        };
        let mut text = render(format, &times);
        if !text.is_empty() {
            text.push('\n');
        }
        text
    }
}

struct Times {
    real: Duration,
    user: Duration,
    system: Duration,
}

/// `%[p][l]R|U|S`, `%P` (CPU percentage) and `%%`. `p` is 0 to 3 decimals
/// (3 when missing); `l` writes `1m2.345s` instead of seconds.
fn render(format: &str, times: &Times) -> String {
    let mut out = String::new();
    let mut chars = format.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let precision = chars
            .next_if(char::is_ascii_digit)
            .and_then(|digit| digit.to_digit(10))
            .map_or(3, |digit| digit.min(3) as usize);
        let long = chars.next_if_eq(&'l').is_some();
        let value = match chars.next() {
            Some('R') => times.real,
            Some('U') => times.user,
            Some('S') => times.system,
            Some('P') => {
                let real = times.real.as_secs_f64();
                let cpu = (times.user + times.system).as_secs_f64();
                let percent = match real > 0.0 {
                    true => cpu / real * 100.0,
                    false => 0.0,
                };
                out.push_str(&format!("{percent:.precision$}"));
                continue;
            }
            Some('%') => {
                out.push('%');
                continue;
            }
            Some(other) => {
                out.push('%');
                out.push(other);
                continue;
            }
            None => {
                out.push('%');
                break;
            }
        };
        out.push_str(&seconds(value, precision, long));
    }
    out
}

fn seconds(value: Duration, precision: usize, long: bool) -> String {
    let total = value.as_secs_f64();
    if !long {
        return format!("{total:.precision$}");
    }
    let minutes = (total / 60.0).floor();
    let rest = total - minutes * 60.0;
    format!("{minutes:.0}m{rest:.precision$}s")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_timeformat() {
        let times = Times {
            real: Duration::from_millis(62_346),
            user: Duration::from_millis(1_500),
            system: Duration::from_millis(250),
        };
        assert_eq!(
            render(DEFAULT_FORMAT, &times),
            "\nreal\t1m2.346s\nuser\t0m1.500s\nsys\t0m0.250s"
        );
        assert_eq!(
            render(POSIX_FORMAT, &times),
            "real 62.35\nuser 1.50\nsys 0.25"
        );
        assert_eq!(render("%0R|%1U|%%|%x|%P", &times), "62|1.5|%|%x|2.807");
    }
}
