//! What the system says about itself in `/proc`, `/sys` and `/etc`, read
//! without running programs, for `sysinfo`, `net` and `disks`. Every file
//! is read below a [`Root`], `/` on a real system and a folder in tests.

use std::path::{Path, PathBuf};

/// The folder `/proc`, `/sys` and `/etc` are read from.
#[derive(Debug, Clone)]
pub struct Root(PathBuf);

impl Root {
    /// The real system.
    pub fn real() -> Self {
        Root(PathBuf::from("/"))
    }

    /// A tree laid out like `/` (tests).
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Root(dir.into())
    }

    /// `path` (absolute, as on the real system) below this root.
    pub fn path(&self, path: &str) -> PathBuf {
        self.0.join(path.trim_start_matches('/'))
    }

    /// The text of `path`, when it can be read.
    pub fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.path(path)).ok()
    }

    /// `PRETTY_NAME` and `ID` of `/etc/os-release` (or `/usr/lib/os-release`).
    pub fn os_release(&self) -> Option<(String, String)> {
        let text = self
            .read("/etc/os-release")
            .or_else(|| self.read("/usr/lib/os-release"))?;
        let field = |key: &str| {
            text.lines().find_map(|line| {
                let value = line.strip_prefix(key)?.strip_prefix('=')?;
                Some(value.trim().trim_matches('"').to_owned())
            })
        };
        let id = field("ID").unwrap_or_default();
        let name = field("PRETTY_NAME").or_else(|| field("NAME"))?;
        Some((name, id))
    }

    pub fn kernel(&self) -> Option<String> {
        let text = self.read("/proc/sys/kernel/osrelease")?;
        Some(text.trim().to_owned()).filter(|kernel| !kernel.is_empty())
    }

    /// Whole seconds since boot.
    pub fn uptime(&self) -> Option<u64> {
        let text = self.read("/proc/uptime")?;
        let seconds: f64 = text.split_whitespace().next()?.parse().ok()?;
        Some(seconds as u64)
    }

    /// The CPU's model and how many threads run at once.
    pub fn cpu(&self) -> Option<(String, usize)> {
        let text = self.read("/proc/cpuinfo")?;
        let value = |line: &str, key: &str| {
            let (name, value) = line.split_once(':')?;
            (name.trim() == key).then(|| value.trim().to_owned())
        };
        let threads = text
            .lines()
            .filter(|line| value(line, "processor").is_some())
            .count();
        // ARM names the model under other keys.
        let model = ["model name", "Model", "Hardware", "cpu model"]
            .iter()
            .find_map(|key| text.lines().find_map(|line| value(line, key)))
            .unwrap_or_default();
        (threads > 0 || !model.is_empty()).then(|| (squeeze(&model), threads.max(1)))
    }

    /// Total and available memory, in bytes.
    pub fn memory(&self) -> Option<(u64, u64)> {
        let text = self.read("/proc/meminfo")?;
        let field = |key: &str| {
            text.lines().find_map(|line| {
                let rest = line.strip_prefix(key)?.strip_prefix(':')?;
                let kib: u64 = rest.split_whitespace().next()?.parse().ok()?;
                Some(kib * 1024)
            })
        };
        let total = field("MemTotal")?;
        let available = field("MemAvailable")
            .or_else(|| field("MemFree"))
            .unwrap_or(0);
        Some((total, available))
    }

    /// 2 or 1 under WSL, from the kernel's own version line.
    pub fn wsl(&self) -> Option<u8> {
        let version = self.read("/proc/version")?.to_ascii_lowercase();
        match () {
            () if version.contains("wsl2") => Some(2),
            () if version.contains("microsoft") => Some(1),
            () => None,
        }
    }

    /// The WSLg version WSL writes in `/mnt/wslg/versions.txt`.
    pub fn wslg(&self) -> Option<String> {
        let text = self.read("/mnt/wslg/versions.txt")?;
        let first = text.lines().next()?;
        let (_, version) = first.rsplit_once(':')?;
        Some(version.trim().to_owned()).filter(|version| !version.is_empty())
    }
}

/// `Intel(R) Core(TM)   i7` with its runs of blanks made one.
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The size of the file system holding a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    pub total: u64,
    /// What an ordinary user may still write.
    pub available: u64,
    pub used: u64,
}

impl Space {
    /// Used, in percent of what can be used (as `df` counts it).
    pub fn percent(self) -> u64 {
        let usable = self.used + self.available;
        match usable {
            0 => 0,
            _ => (self.used * 100).div_ceil(usable),
        }
    }
}

/// The file system holding `path`; None when it cannot be asked.
pub fn space(path: &Path) -> Option<Space> {
    let stat = nix::sys::statvfs::statvfs(path).ok()?;
    let block = stat.fragment_size();
    let total = stat.blocks() * block;
    let free = stat.blocks_free() * block;
    Some(Space {
        total,
        available: stat.blocks_available() * block,
        used: total.saturating_sub(free),
    })
}

/// A fake `/` with `files` written in it; the caller removes the folder.
#[cfg(test)]
pub fn fake(name: &str, files: &[(&str, &str)]) -> (Root, PathBuf) {
    let dir = std::env::temp_dir().join(format!("hzksh-sysread-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let file = dir.join(path.trim_start_matches('/'));
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(&dir));
        let _ = std::fs::write(file, text);
    }
    (Root::at(&dir), dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_is_read_below_the_root() {
        let (root, dir) = fake(
            "facts",
            &[
                (
                    "/etc/os-release",
                    "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n",
                ),
                (
                    "/proc/sys/kernel/osrelease",
                    "6.6.87.2-microsoft-standard-WSL2\n",
                ),
                ("/proc/uptime", "11520.42 90000.10\n"),
                (
                    "/proc/cpuinfo",
                    "processor\t: 0\nmodel name\t: AMD Ryzen 7  5800X 8-Core Processor\n\nprocessor\t: 1\nmodel name\t: AMD Ryzen 7  5800X 8-Core Processor\n",
                ),
                (
                    "/proc/meminfo",
                    "MemTotal:       16384000 kB\nMemFree:  100 kB\nMemAvailable:    8192000 kB\n",
                ),
                (
                    "/proc/version",
                    "Linux version 6.6.87.2-microsoft-standard-WSL2 (root@host)\n",
                ),
                (
                    "/mnt/wslg/versions.txt",
                    "WSLg ( x86_64 ): 1.0.66\nBuilt at: x\n",
                ),
            ],
        );
        assert_eq!(
            root.os_release(),
            Some(("Ubuntu 24.04.1 LTS".to_owned(), "ubuntu".to_owned()))
        );
        assert_eq!(
            root.kernel().as_deref(),
            Some("6.6.87.2-microsoft-standard-WSL2")
        );
        assert_eq!(root.uptime(), Some(11520));
        assert_eq!(
            root.cpu(),
            Some(("AMD Ryzen 7 5800X 8-Core Processor".to_owned(), 2))
        );
        assert_eq!(root.memory(), Some((16_777_216_000, 8_388_608_000)));
        assert_eq!(root.wsl(), Some(2));
        assert_eq!(root.wslg().as_deref(), Some("1.0.66"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_is_missing_is_none() {
        let (root, dir) = fake("empty", &[("/proc/version", "Linux version 6.1.0 (gcc)\n")]);
        assert_eq!(root.os_release(), None);
        assert_eq!(root.uptime(), None);
        assert_eq!(root.cpu(), None);
        assert_eq!(root.memory(), None);
        assert_eq!(root.wsl(), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn used_space_is_counted_as_df_counts_it() {
        let space = Space {
            total: 100,
            available: 5,
            used: 90,
        };
        assert_eq!(space.percent(), 95);
        assert!(super::space(&std::env::temp_dir()).is_some_and(|space| space.total > 0));
    }
}
