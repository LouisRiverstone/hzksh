//! What the system says about itself in `/proc`, `/sys` and `/etc`, read
//! without running programs, for `sysinfo`, `net`, `disks`, `ptree` and `whouses`. Every file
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

/// The maker of a PCI vendor id (`0x10de`), or the id itself.
fn vendor(id: &str) -> String {
    let name = match id.trim().to_ascii_lowercase().as_str() {
        "0x10de" => "NVIDIA",
        "0x1002" => "AMD",
        "0x8086" => "Intel",
        "0x1af4" => "virtio",
        "0x15ad" => "VMware",
        "0x1234" => "QEMU",
        "0x1414" => "Microsoft",
        "0x5143" => "Qualcomm",
        "0x1a03" => "ASPEED",
        "0x102b" => "Matrox",
        other => return other.to_owned(),
    };
    name.to_owned()
}

impl Root {
    /// The graphics cards of `/sys/class/drm` (`card0`, not its outputs
    /// `card0-HDMI-A-1`), as `NVIDIA (nvidia)`: the maker and the driver.
    pub fn gpus(&self) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(self.path("/sys/class/drm")) else {
            return Vec::new();
        };
        let mut cards: Vec<String> = entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| {
                name.strip_prefix("card").is_some_and(|number| {
                    !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())
                })
            })
            .collect();
        cards.sort_by_key(|name| name[4..].parse::<u32>().unwrap_or(u32::MAX));
        cards
            .iter()
            .filter_map(|card| {
                let device = format!("/sys/class/drm/{card}/device");
                let maker = self.read(&format!("{device}/vendor")).map(|id| vendor(&id));
                let driver = self.read(&format!("{device}/uevent")).and_then(|uevent| {
                    uevent
                        .lines()
                        .find_map(|line| line.strip_prefix("DRIVER="))
                        .map(|driver| driver.trim().to_owned())
                });
                match (maker, driver) {
                    (Some(maker), Some(driver)) => Some(format!("{maker} ({driver})")),
                    (Some(maker), None) => Some(maker),
                    (None, Some(driver)) => Some(driver),
                    (None, None) => None,
                }
            })
            .collect()
    }

    /// WSL's door to the Windows GPU, `/dev/dxg`, is there.
    pub fn dxg(&self) -> bool {
        self.path("/dev/dxg").exists()
    }
}

/// `Intel(R) Core(TM)   i7` with its runs of blanks made one.
fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A network interface as `/sys/class/net` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub name: String,
    /// Turned on (`IFF_UP`) and not reported down.
    pub up: bool,
    /// The hardware address; None for loopback and tunnels.
    pub mac: Option<String>,
}

/// What `/etc/resolv.conf` names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolver {
    pub servers: Vec<String>,
    pub search: Vec<String>,
    /// Behind systemd-resolved's stub (`127.0.0.53`): the servers it asks.
    pub upstream: Vec<String>,
}

fn resolv_conf(text: &str) -> (Vec<String>, Vec<String>) {
    let mut servers = Vec::new();
    let mut search = Vec::new();
    for line in text.lines() {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("nameserver") => servers.extend(words.next().map(str::to_owned)),
            Some("search" | "domain") => search.extend(words.map(str::to_owned)),
            _ => {}
        }
    }
    search.dedup();
    (servers, search)
}

impl Root {
    /// The interfaces in `/sys/class/net`, sorted by name, loopback last.
    pub fn links(&self) -> Vec<Link> {
        let dir = self.path("/sys/class/net");
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort_by_key(|name| (name == "lo", name.clone()));
        names
            .into_iter()
            .map(|name| {
                let field = |file: &str| {
                    self.read(&format!("/sys/class/net/{name}/{file}"))
                        .map(|text| text.trim().to_owned())
                };
                let flags = field("flags")
                    .and_then(|hex| u32::from_str_radix(hex.trim_start_matches("0x"), 16).ok())
                    .unwrap_or(0);
                let up = flags & 1 == 1 && field("operstate").as_deref() != Some("down");
                let mac = field("address")
                    .filter(|mac| !mac.is_empty() && mac.chars().any(|c| c != '0' && c != ':'));
                Link { name, up, mac }
            })
            .collect()
    }

    /// Each default route: the interface and the gateway, IPv4 from
    /// `/proc/net/route`, then IPv6 from `/proc/net/ipv6_route`.
    pub fn gateways(&self) -> Vec<(String, std::net::IpAddr)> {
        let mut found = Vec::new();
        let table = self.read("/proc/net/route").unwrap_or_default();
        for line in table.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [iface, destination, gateway, ..] = fields.as_slice() else {
                continue;
            };
            let Ok(raw) = u32::from_str_radix(gateway, 16) else {
                continue;
            };
            if *destination == "00000000" && raw != 0 {
                let address = std::net::Ipv4Addr::from(raw.to_le_bytes());
                found.push(((*iface).to_owned(), address.into()));
            }
        }
        let table = self.read("/proc/net/ipv6_route").unwrap_or_default();
        for line in table.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [destination, prefix, _, _, hop, .., iface] = fields.as_slice() else {
                continue;
            };
            let zero = |hex: &str| hex.bytes().all(|b| b == b'0');
            if !zero(destination) || *prefix != "00" || zero(hop) || *iface == "lo" {
                continue;
            }
            let Ok(raw) = u128::from_str_radix(hop, 16) else {
                continue;
            };
            let address = std::net::IpAddr::from(std::net::Ipv6Addr::from(raw));
            if !found.contains(&((*iface).to_owned(), address)) {
                found.push(((*iface).to_owned(), address));
            }
        }
        found
    }

    /// The name servers and search domains in use; behind systemd-resolved
    /// also the servers it forwards to.
    pub fn resolver(&self) -> Resolver {
        let (servers, search) = resolv_conf(&self.read("/etc/resolv.conf").unwrap_or_default());
        let upstream = match servers.iter().any(|server| server == "127.0.0.53") {
            true => {
                resolv_conf(
                    &self
                        .read("/run/systemd/resolve/resolv.conf")
                        .unwrap_or_default(),
                )
                .0
            }
            false => Vec::new(),
        };
        Resolver {
            servers,
            search,
            upstream,
        }
    }
}

/// Every address of every interface, with its prefix length (`getifaddrs`,
/// a call into the C library: nothing runs).
pub fn addresses() -> Vec<(String, std::net::IpAddr, u32)> {
    let Ok(found) = nix::ifaddrs::getifaddrs() else {
        return Vec::new();
    };
    found
        .filter_map(|entry| {
            let address = entry.address?;
            let mask = entry.netmask;
            if let Some(v4) = address.as_sockaddr_in() {
                let prefix = mask
                    .as_ref()
                    .and_then(|mask| mask.as_sockaddr_in())
                    .map_or(32, |mask| u32::from(mask.ip()).count_ones());
                return Some((entry.interface_name, v4.ip().into(), prefix));
            }
            let v6 = address.as_sockaddr_in6()?;
            let prefix = mask
                .as_ref()
                .and_then(|mask| mask.as_sockaddr_in6())
                .map_or(128, |mask| u128::from(mask.ip()).count_ones());
            Some((entry.interface_name, v6.ip().into(), prefix))
        })
        .collect()
}

/// A mounted file system, from `/proc/self/mounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub device: String,
    pub point: PathBuf,
    pub kind: String,
}

/// File systems that hold no files of a disk: memory, kernel views,
/// layers of containers, snaps.
const NOT_DISKS: [&str; 30] = [
    "tmpfs",
    "devtmpfs",
    "ramfs",
    "rootfs",
    "overlay",
    "proc",
    "sysfs",
    "cgroup",
    "cgroup2",
    "devpts",
    "mqueue",
    "debugfs",
    "tracefs",
    "securityfs",
    "pstore",
    "bpf",
    "fusectl",
    "configfs",
    "hugetlbfs",
    "autofs",
    "binfmt_misc",
    "squashfs",
    "nsfs",
    "rpc_pipefs",
    "efivarfs",
    "selinuxfs",
    "nfsd",
    "fuse.lxcfs",
    "fuse.portal",
    "fuse.gvfsd-fuse",
];

/// Folders whose mounts belong to the system: WSL's drivers and its
/// graphics, the kernel's views, snaps.
const SYSTEM_POINTS: [&str; 7] = [
    "/usr/lib/wsl",
    "/mnt/wslg",
    "/proc",
    "/sys",
    "/dev",
    "/snap",
    "/run/credentials",
];

/// `\040` and the other octal escapes of a mounts line.
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let code = bytes
            .get(at + 1..at + 4)
            .filter(|_| bytes[at] == b'\\')
            .and_then(|digits| u8::from_str_radix(std::str::from_utf8(digits).ok()?, 8).ok());
        match code {
            Some(byte) => {
                out.push(byte);
                at += 4;
            }
            None => {
                out.push(bytes[at]);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Root {
    /// The mounts that are disks: no memory or kernel file systems, no
    /// system folders, and each device once (at its first mount).
    pub fn disks(&self) -> Vec<Mount> {
        let text = self.read("/proc/self/mounts").unwrap_or_default();
        let mut seen: Vec<String> = Vec::new();
        let mut found = Vec::new();
        for line in text.lines() {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let [device, point, kind, ..] = fields.as_slice() else {
                continue;
            };
            let point = unescape(point);
            let system = SYSTEM_POINTS.iter().any(|dir| {
                point == *dir
                    || point
                        .strip_prefix(dir)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            if NOT_DISKS.contains(kind) || system {
                continue;
            }
            let device = unescape(device);
            // A device mounted twice (a bind mount, btrfs subvolumes) shares
            // its space: shown once.
            if device.starts_with('/') && seen.contains(&device) {
                continue;
            }
            seen.push(device.clone());
            found.push(Mount {
                device,
                point: PathBuf::from(point),
                kind: (*kind).to_owned(),
            });
        }
        found
    }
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
    // The block counts are u64 on Linux and u32 on macOS.
    #[allow(clippy::useless_conversion)]
    let [block, blocks, free, available] = [
        u64::from(stat.fragment_size()),
        u64::from(stat.blocks()),
        u64::from(stat.blocks_free()),
        u64::from(stat.blocks_available()),
    ];
    let total = blocks * block;
    Some(Space {
        total,
        available: available * block,
        used: total.saturating_sub(free * block),
    })
}

/// One process, as `/proc/PID` tells it.
#[derive(Debug, Clone, PartialEq)]
pub struct Task {
    pub pid: u32,
    /// The parent's pid; 0 for the first processes of the system.
    pub ppid: u32,
    /// The real user id; `None` when `status` cannot be read.
    pub uid: Option<u32>,
    /// The program name (`comm`).
    pub name: String,
    /// The command line, arguments joined by spaces; `[name]` for kernel threads.
    pub command: String,
    /// `R`, `S`, `Z`…: `Z` has ended and waits for its parent.
    pub state: char,
    /// Average CPU use over its life, in percent of one core (as `ps`).
    pub cpu: f32,
    /// Resident memory, in bytes.
    pub memory: u64,
}

impl Root {
    /// Process `pid`, when it is still there.
    pub fn process(&self, pid: u32) -> Option<Task> {
        let dir = format!("/proc/{pid}");
        let stat = self.read(&format!("{dir}/stat"))?;
        let (name, fields) = crate::procs::stat_fields(&stat)?;
        // After the name: state is field 3 of the file, so index 0 here.
        let number = |field: usize| {
            fields
                .get(field - 3)
                .and_then(|value| value.parse::<f64>().ok())
        };
        let state = fields.first()?.chars().next()?;
        let ppid = fields.get(1)?.parse().ok()?;
        let ticks = crate::procs::clock_ticks();
        let busy = (number(14).unwrap_or(0.0) + number(15).unwrap_or(0.0)) / ticks;
        let elapsed = self.uptime_exact().unwrap_or(0.0) - number(22).unwrap_or(0.0) / ticks;
        let cpu = match elapsed > 0.0 {
            true => (busy / elapsed * 100.0) as f32,
            false => 0.0,
        };
        let memory = self
            .read(&format!("{dir}/statm"))
            .and_then(|statm| statm.split_whitespace().nth(1)?.parse::<u64>().ok())
            .map_or(0, |pages| pages * crate::procs::page_size());
        let uid = self.read(&format!("{dir}/status")).and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("Uid:")?
                    .split_whitespace()
                    .next()?
                    .parse()
                    .ok()
            })
        });
        let command = std::fs::read(self.path(&format!("{dir}/cmdline")))
            .ok()
            .map(|raw| {
                raw.split(|byte| *byte == 0)
                    .filter(|part| !part.is_empty())
                    .map(|part| String::from_utf8_lossy(part).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|command| !command.is_empty())
            .unwrap_or_else(|| format!("[{name}]"));
        Some(Task {
            pid,
            ppid,
            uid,
            name: name.to_owned(),
            command,
            state,
            cpu,
            memory,
        })
    }

    /// Every process that can be read, by pid.
    pub fn processes(&self) -> Vec<Task> {
        self.pids()
            .into_iter()
            .filter_map(|pid| self.process(pid))
            .collect()
    }

    /// Seconds since boot, with their fraction.
    fn uptime_exact(&self) -> Option<f64> {
        let text = self.read("/proc/uptime")?;
        text.split_whitespace().next()?.parse().ok()
    }
}

/// How a process holds a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// An open file descriptor.
    Fd(u32),
    /// Its current folder.
    Cwd,
    /// The root it sees (`chroot`).
    Root,
    /// The program it runs.
    Exe,
    /// A library or file mapped in its memory.
    Mapped,
}

/// A file deleted while a process still holds it open: its space is only
/// given back when the process closes it or ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub pid: u32,
    pub name: String,
    pub fd: u32,
    /// Where it was, without the kernel's ` (deleted)`.
    pub path: String,
    pub bytes: u64,
    /// Device and inode: the same file held twice takes its space once.
    pub file: (u64, u64),
}

/// The marker the kernel puts after the path of a deleted file.
const DELETED: &str = " (deleted)";

impl Root {
    /// The pids in `/proc`, in order.
    pub fn pids(&self) -> Vec<u32> {
        let mut pids: Vec<u32> = std::fs::read_dir(self.path("/proc"))
            .map(|entries| {
                entries
                    .filter_map(Result::ok)
                    .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                    .collect()
            })
            .unwrap_or_default();
        pids.sort_unstable();
        pids
    }

    /// What process `pid` holds, with how: its open files (as the kernel
    /// names them: `socket:[123]`, `/path (deleted)`), folder, root,
    /// program and mapped files. `None` when its files cannot be read: a
    /// process of another user, or one that ended.
    pub fn holds(&self, pid: u32) -> Option<Vec<(Hold, String)>> {
        let dir = format!("/proc/{pid}");
        let link = |name: &str| {
            std::fs::read_link(self.path(&format!("{dir}/{name}")))
                .ok()
                .map(|target| target.to_string_lossy().into_owned())
        };
        let fds = std::fs::read_dir(self.path(&format!("{dir}/fd"))).ok()?;
        let mut found: Vec<(Hold, String)> = fds
            .filter_map(Result::ok)
            .filter_map(|entry| {
                let fd: u32 = entry.file_name().to_str()?.parse().ok()?;
                let target = std::fs::read_link(entry.path()).ok()?;
                Some((Hold::Fd(fd), target.to_string_lossy().into_owned()))
            })
            .collect();
        found.sort_by_key(|(hold, _)| match hold {
            Hold::Fd(fd) => *fd,
            _ => 0,
        });
        for (hold, name) in [(Hold::Cwd, "cwd"), (Hold::Root, "root"), (Hold::Exe, "exe")] {
            found.extend(link(name).map(|target| (hold, target)));
        }
        let maps = self.read(&format!("{dir}/maps")).unwrap_or_default();
        let mut mapped: Vec<String> = maps
            .lines()
            .filter_map(|line| {
                let path = line.split_whitespace().nth(5)?;
                // The rest of the line: a path may hold spaces.
                let at = line.find(path)?;
                path.starts_with('/').then(|| line[at..].to_owned())
            })
            .collect();
        mapped.dedup();
        found.extend(mapped.into_iter().map(|path| (Hold::Mapped, path)));
        Some(found)
    }

    /// The socket inodes listening on `port` over TCP or bound to it over
    /// UDP, IPv4 and IPv6.
    pub fn sockets_on(&self, port: u16) -> Vec<u64> {
        let mut inodes = Vec::new();
        for (table, tcp) in [
            ("tcp", true),
            ("tcp6", true),
            ("udp", false),
            ("udp6", false),
        ] {
            if let Some(text) = self.read(&format!("/proc/net/{table}")) {
                inodes.extend(crate::procs::sockets_on(&text, port, tcp));
            }
        }
        inodes.retain(|inode| *inode != 0);
        inodes.sort_unstable();
        inodes.dedup();
        inodes
    }

    /// The deleted files the readable processes still hold open, biggest
    /// first.
    pub fn deleted_open(&self) -> Vec<Deleted> {
        use std::os::unix::fs::MetadataExt;
        let mut found = Vec::new();
        for pid in self.pids() {
            let Some(holds) = self.holds(pid) else {
                continue;
            };
            for (hold, target) in holds {
                let Hold::Fd(fd) = hold else {
                    continue;
                };
                let Some(path) = target.strip_suffix(DELETED) else {
                    continue;
                };
                // Memory that never was a file: `/memfd:name (deleted)`.
                if !path.starts_with('/') || path.starts_with("/memfd:") {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(self.path(&format!("/proc/{pid}/fd/{fd}"))) else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let name = self.process(pid).map(|task| task.name).unwrap_or_default();
                found.push(Deleted {
                    pid,
                    name,
                    fd,
                    path: path.to_owned(),
                    bytes: meta.blocks() * 512,
                    file: (meta.dev(), meta.ino()),
                });
            }
        }
        found.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.pid.cmp(&b.pid)));
        found
    }
}

/// The space `files` take on disk, each file once.
pub fn deleted_bytes(files: &[Deleted]) -> u64 {
    let mut seen = std::collections::HashSet::new();
    files
        .iter()
        .filter(|file| seen.insert(file.file))
        .map(|file| file.bytes)
        .sum()
}

/// A fake `/` with `files` written in it; the caller removes the folder.
#[cfg(test)]
pub fn fake(name: &str, files: &[(&str, &str)]) -> (Root, hzksh_testdir::TempDir) {
    let dir = hzksh_testdir::TempDir::at(
        std::env::temp_dir().join(format!("hzksh-sysread-{name}-{}", std::process::id())),
    );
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
    fn graphics_cards_are_read_from_drm_without_their_outputs() {
        let (root, dir) = fake(
            "gpus",
            &[
                ("/sys/class/drm/card1/device/vendor", "0x10de\n"),
                (
                    "/sys/class/drm/card1/device/uevent",
                    "DRIVER=nvidia\nPCI_ID=10DE:2484\n",
                ),
                ("/sys/class/drm/card0/device/vendor", "0x8086\n"),
                ("/sys/class/drm/card0/device/uevent", "DRIVER=i915\n"),
                ("/sys/class/drm/card0-HDMI-A-1/status", "connected\n"),
                ("/sys/class/drm/card2/device/vendor", "0xabcd\n"),
                ("/sys/class/drm/renderD128/dev", "226:128\n"),
                ("/sys/class/drm/version", "drm 1.1.0\n"),
            ],
        );
        assert_eq!(
            root.gpus(),
            vec![
                "Intel (i915)".to_owned(),
                "NVIDIA (nvidia)".to_owned(),
                "0xabcd".to_owned()
            ]
        );
        assert!(!root.dxg());
        let _ = std::fs::remove_dir_all(dir);
        let (root, dir) = fake("dxg", &[("/dev/dxg", "")]);
        assert!(root.gpus().is_empty());
        assert!(root.dxg());
        let _ = std::fs::remove_dir_all(dir);
    }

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
    fn processes_are_read_below_the_root() {
        let ticks = crate::procs::clock_ticks();
        // Started at boot + 10 s, busy for 5 s, 110 s after boot: 5%.
        let start = (10.0 * ticks) as u64;
        let busy = (2.5 * ticks) as u64;
        let stat = format!(
            "7 (my (odd) name) S 1 7 7 0 -1 0 0 0 0 0 {busy} {busy} 0 0 20 0 1 0 {start} 0"
        );
        let (root, dir) = fake(
            "tasks",
            &[
                ("/proc/uptime", "110.00 50.00\n"),
                ("/proc/7/stat", &stat),
                ("/proc/7/statm", "100 3 0 0 0 0 0\n"),
                ("/proc/7/status", "Name:\tx\nUid:\t1000\t1000\t1000\t1000\n"),
                ("/proc/7/cmdline", "node\0server.js\0"),
                (
                    "/proc/2/stat",
                    "2 (kthreadd) S 0 0 0 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0",
                ),
                ("/proc/self/stat", "not a pid"),
            ],
        );
        let tasks = root.processes();
        assert_eq!(tasks.len(), 2);
        let (kernel, node) = (&tasks[0], &tasks[1]);
        assert_eq!((kernel.pid, kernel.ppid, kernel.uid), (2, 0, None));
        assert_eq!(kernel.command, "[kthreadd]");
        assert_eq!(
            (node.pid, node.ppid, node.uid, node.state),
            (7, 1, Some(1000), 'S')
        );
        assert_eq!(node.name, "my (odd) name");
        assert_eq!(node.command, "node server.js");
        assert_eq!(node.memory, 3 * crate::procs::page_size());
        assert!((node.cpu - 5.0).abs() < 0.1, "{}", node.cpu);
        assert!(root.process(99).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn what_a_process_holds_is_read_below_the_root() {
        let (root, dir) = fake(
            "holds",
            &[
                (
                    "/proc/5/stat",
                    "5 (node) S 1 5 5 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0",
                ),
                (
                    "/proc/5/maps",
                    "7f00-7f01 r-xp 00000000 08:01 12 /usr/lib/libc.so.6\n\
                     7f01-7f02 r--p 00001000 08:01 12 /usr/lib/libc.so.6\n\
                     7f02-7f03 rw-p 00000000 00:00 0 [heap]\n\
                     7f03-7f04 r--p 00000000 08:01 13 /home/me/my data.bin\n",
                ),
                (
                    "/proc/6/stat",
                    "6 (other) S 1 6 6 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 1 0",
                ),
                (
                    "/proc/net/tcp",
                    "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
                     0: 00000000:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 777 1\n\
                     1: 0100007F:0BB8 0100007F:9000 01 00000000:00000000 00:00000000 00000000  1000        0 778 1\n",
                ),
                ("/held/big.log (deleted)", &"x".repeat(9000)),
            ],
        );
        let fd = dir.join("proc/5/fd");
        std::fs::create_dir_all(&fd).unwrap();
        let held = dir.join("held/big.log (deleted)");
        std::os::unix::fs::symlink("socket:[777]", fd.join("3")).unwrap();
        std::os::unix::fs::symlink("/home/me/app/log.txt", fd.join("10")).unwrap();
        std::os::unix::fs::symlink(&held, fd.join("4")).unwrap();
        std::os::unix::fs::symlink(&held, fd.join("5")).unwrap();
        std::os::unix::fs::symlink("/memfd:jit (deleted)", fd.join("6")).unwrap();
        std::os::unix::fs::symlink("/home/me/app", dir.join("proc/5/cwd")).unwrap();
        let holds = root.holds(5).unwrap();
        assert_eq!(holds[0], (Hold::Fd(3), "socket:[777]".to_owned()));
        assert_eq!(holds[4], (Hold::Fd(10), "/home/me/app/log.txt".to_owned()));
        assert!(holds.contains(&(Hold::Cwd, "/home/me/app".to_owned())));
        let mapped: Vec<&str> = holds
            .iter()
            .filter(|(hold, _)| *hold == Hold::Mapped)
            .map(|(_, path)| path.as_str())
            .collect();
        assert_eq!(mapped, ["/usr/lib/libc.so.6", "/home/me/my data.bin"]);
        // Another user's: its files cannot be read.
        assert!(root.holds(6).is_none());
        // Only the one listening, not the connection on the same port.
        assert_eq!(root.sockets_on(3000), [777]);
        let deleted = root.deleted_open();
        assert_eq!(deleted.len(), 2);
        assert_eq!(
            deleted[0].path,
            held.to_string_lossy().trim_end_matches(" (deleted)")
        );
        assert_eq!((deleted[0].pid, deleted[0].name.as_str()), (5, "node"));
        // Held twice, counted once.
        assert_eq!(deleted_bytes(&deleted), deleted[0].bytes);
        assert!(deleted[0].bytes >= 9000);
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
