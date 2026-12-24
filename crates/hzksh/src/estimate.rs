//! How long a command usually takes, from the history: the median of its
//! last successful runs in the same directory. Shown in the tab title while
//! it runs (`~3m10s`) and next to the duration when it took much longer.

use std::time::Duration;

/// Fewer runs than this say nothing about the usual time.
const MIN_RUNS: usize = 2;
/// Below this an estimate is noise: the title stays as it was.
pub const SHOWN_FROM: Duration = Duration::from_secs(1);

/// The median of `runs`, once there are enough of them.
pub fn usual(mut runs: Vec<Duration>) -> Option<Duration> {
    if runs.len() < MIN_RUNS {
        return None;
    }
    runs.sort_unstable();
    let middle = runs.len() / 2;
    Some(match runs.len() % 2 {
        0 => (runs[middle - 1] + runs[middle]) / 2,
        _ => runs[middle],
    })
}

/// At least twice the usual time, and 5 seconds more: a slow day, not
/// a few milliseconds of jitter.
pub fn much_slower(took: Duration, usual: Duration) -> bool {
    took >= usual * 2 && took >= usual + Duration::from_secs(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn the_usual_time_is_the_median() {
        assert_eq!(usual(vec![secs(10)]), None);
        assert_eq!(usual(vec![secs(10), secs(30)]), Some(secs(20)));
        assert_eq!(usual(vec![secs(300), secs(10), secs(12)]), Some(secs(12)));
    }

    #[test]
    fn much_slower_ignores_jitter() {
        assert!(much_slower(secs(40), secs(12)));
        assert!(!much_slower(secs(20), secs(12)));
        assert!(!much_slower(
            Duration::from_millis(900),
            Duration::from_millis(300)
        ));
    }
}
