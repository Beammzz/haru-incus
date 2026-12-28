//! Host facts: `host.info`, the periodic stats and the `hello` fields. Every
//! path is read under `root` (`/` in production) so tests can use fixtures.

use std::collections::BTreeSet;
use std::ffi::{CString, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use anyhow::Context;
use serde::Serialize;

/// The `host.info` result, also pushed as `stats`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HostInfo {
    pub hostname: String,
    pub uptime_s: u64,
    pub load1: f64,
    pub mem_total: u64,
    pub mem_used: u64,
    pub disk_total: u64,
    pub disk_used: u64,
}

/// Read the host facts under `root`.
pub fn host_info(root: &Path) -> anyhow::Result<HostInfo> {
    let (mem_total, mem_used) = memory(&read(root, "proc/meminfo")?)?;
    let (disk_total, disk_used) = disk(root)?;
    Ok(HostInfo {
        hostname: hostname(root),
        uptime_s: first_number(&read(root, "proc/uptime")?).context("parsing /proc/uptime")? as u64,
        load1: first_number(&read(root, "proc/loadavg")?).context("parsing /proc/loadavg")?,
        mem_total,
        mem_used,
        disk_total,
        disk_used,
    })
}

/// Time the CPUs have spent since boot, all cores together, in clock ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuTimes {
    total: u64,
    busy: u64,
}

impl CpuTimes {
    /// The part (0 to 1) of the time since `earlier` that the CPUs were busy.
    /// `None` if the counters stood still or went backwards.
    pub fn used_since(&self, earlier: &CpuTimes) -> Option<f64> {
        let total = self.total.checked_sub(earlier.total)?;
        let busy = self.busy.checked_sub(earlier.busy)?;
        // The kernel's idle time can go back a little: never more than 1.
        (total > 0).then(|| (busy as f64 / total as f64 * 1000.0).round().min(1000.0) / 1000.0)
    }
}

/// The CPU times under `root`, or `None` if they can't be read.
pub fn cpu_times(root: &Path) -> Option<CpuTimes> {
    parse_cpu(&read(root, "proc/stat").ok()?)
}

/// The `cpu` line: user, nice, system, idle, iowait, irq, softirq, steal. The
/// guest times after them are part of user and nice.
fn parse_cpu(stat: &str) -> Option<CpuTimes> {
    let line = stat.lines().find_map(|l| l.strip_prefix("cpu "))?;
    let ticks: Vec<u64> = line
        .split_whitespace()
        .take(8)
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    let idle = ticks.get(3)? + ticks.get(4).unwrap_or(&0);
    let total = ticks.iter().sum::<u64>();
    Some(CpuTimes {
        total,
        busy: total - idle,
    })
}

/// Bytes received and sent since boot on the network hardware.
#[derive(Default)]
pub struct NetBytes {
    /// The interfaces of the last reading.
    seen: Option<BTreeSet<OsString>>,
}

impl NetBytes {
    /// The sums of the interfaces under `root`. Bridges, `veth*` and VPNs aren't
    /// hardware: what goes over them goes over it too, or stays inside the host.
    /// `None` if there is none, and once when they aren't those of the last
    /// reading: one that comes back from an instance brings all it ever counted,
    /// which would look like the traffic of a moment.
    pub fn read(&mut self, root: &Path) -> Option<(u64, u64)> {
        let mut names = BTreeSet::new();
        let mut sum = (0, 0);
        let interfaces = std::fs::read_dir(root.join("sys/class/net")).ok();
        for entry in interfaces.into_iter().flatten().flatten() {
            let dir = entry.path();
            if !dir.join("device").exists() {
                continue;
            }
            let count = |name: &str| -> Option<u64> {
                let text = std::fs::read_to_string(dir.join("statistics").join(name)).ok()?;
                text.trim().parse().ok()
            };
            if let (Some(rx), Some(tx)) = (count("rx_bytes"), count("tx_bytes")) {
                names.insert(entry.file_name());
                sum = (sum.0 + rx, sum.1 + tx);
            }
        }
        let none = names.is_empty();
        let same = self.seen.as_ref().is_none_or(|seen| *seen == names);
        self.seen = Some(names);
        (same && !none).then_some(sum)
    }
}

/// Host battery reading from `/sys/class/power_supply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Battery {
    /// Charge level, 0 to 100.
    pub percent: u8,
    /// Kernel status text (for example `Charging`, `Discharging`, `Full`).
    pub status: Option<String>,
}

/// Read the first present system battery under `<root>/sys/class/power_supply`.
/// Skips peripheral batteries (`scope == "Device"`) and non-battery supplies.
pub fn battery(root: &Path) -> Option<Battery> {
    let mut entries: Vec<_> = std::fs::read_dir(root.join("sys/class/power_supply"))
        .ok()?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let dir = entry.path();
        let field = |name: &str| {
            std::fs::read_to_string(dir.join(name))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        if !field("type").is_some_and(|t| t.eq_ignore_ascii_case("battery")) {
            continue;
        }
        if field("present").as_deref() == Some("0") {
            continue;
        }
        if field("scope").is_some_and(|s| s.eq_ignore_ascii_case("device")) {
            continue;
        }
        let Some(percent) = field("capacity").and_then(|c| c.parse::<u8>().ok()) else {
            continue;
        };
        let status = field("status").filter(|s| !s.eq_ignore_ascii_case("unknown"));
        return Some(Battery {
            percent: percent.min(100),
            status,
        });
    }
    None
}

/// The kernel's hostname, or `unknown`.
pub fn hostname(root: &Path) -> String {
    read(root, "proc/sys/kernel/hostname")
        .map(|s| s.trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The kernel release (`uname -r`), or `unknown`.
pub fn kernel(root: &Path) -> String {
    read(root, "proc/sys/kernel/osrelease")
        .map(|s| s.trim().to_owned())
        .unwrap_or_else(|_| "unknown".to_owned())
}

/// `PRETTY_NAME` (else `NAME`) from `/etc/os-release`, or `unknown`.
pub fn os(root: &Path) -> String {
    let text = read(root, "etc/os-release").unwrap_or_default();
    let field = |key: &str| {
        text.lines().find_map(|l| {
            let v = l.strip_prefix(key)?.strip_prefix('=')?;
            Some(v.trim().trim_matches('"').to_owned())
        })
    };
    field("PRETTY_NAME")
        .or_else(|| field("NAME"))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The target of the symlink at `rel` under `root`, if it is one.
pub fn link_target(root: &Path, rel: &str) -> Option<String> {
    read_link_target(&root.join(rel))
}

/// The kernel symlink target under `<root>/<sys_rel>`: `kernel`, falling back
/// to `kernel-modules` when `kernel` is absent (for example when
/// `boot.kernel.enable = false`).
pub fn kernel_target(root: &Path, sys_rel: &str) -> Option<String> {
    let sys = root.join(sys_rel);
    read_link_target(&sys.join("kernel")).or_else(|| read_link_target(&sys.join("kernel-modules")))
}

fn read_link_target(path: &Path) -> Option<String> {
    std::fs::read_link(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn read(root: &Path, rel: &str) -> anyhow::Result<String> {
    let path = root.join(rel);
    std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
}

fn first_number(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

/// `(MemTotal, MemTotal - MemAvailable)` in bytes.
fn memory(meminfo: &str) -> anyhow::Result<(u64, u64)> {
    let kib = |key: &str| -> anyhow::Result<u64> {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
            .with_context(|| format!("no {key} in /proc/meminfo"))
    };
    let total = kib("MemTotal")? * 1024;
    let available = kib("MemAvailable")? * 1024;
    Ok((total, total.saturating_sub(available)))
}

/// `(total, used)` bytes of the filesystem at `root`.
pub(crate) fn disk(root: &Path) -> anyhow::Result<(u64, u64)> {
    let path = CString::new(root.as_os_str().as_bytes())?;
    // SAFETY: `path` is a valid C string and `st` a valid out-pointer.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("statvfs {}", root.display()));
    }
    let frsize = st.f_frsize as u64;
    let total = st.f_blocks as u64 * frsize;
    let free = st.f_bfree as u64 * frsize;
    Ok((total, total.saturating_sub(free)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_used_is_total_minus_available() {
        let text = "MemTotal:       16384 kB\nMemFree:  100 kB\nMemAvailable:    4096 kB\n";
        assert_eq!(memory(text).unwrap(), (16384 * 1024, 12288 * 1024));
        assert!(memory("MemTotal: 1 kB\n").is_err());
    }

    #[test]
    fn cpu_used_is_the_busy_part_between_two_readings() {
        let at = |line: &str| parse_cpu(&format!("cpu  {line}\ncpu0 1 1 1 1\n")).unwrap();
        // user nice system idle iowait irq softirq steal guest guest_nice
        let first = at("100 0 100 700 100 0 0 0 50 0");
        // 200 ticks more: 40 busy, 100 idle, 60 waiting for the disk.
        let second = at("120 0 120 800 160 0 0 0 90 0");
        assert_eq!(second.used_since(&first), Some(0.2));
        // Stood still, and went back.
        assert_eq!(first.used_since(&first), None);
        assert_eq!(first.used_since(&second), None);
        // Idle time that went back a little doesn't make more than all.
        let third = at("180 0 120 795 160 0 0 0 0 0");
        assert_eq!(third.used_since(&second), Some(1.0));
        assert_eq!(parse_cpu("cpu0 1 2 3 4\n"), None);
        assert_eq!(parse_cpu("cpu  1 2 x 4\n"), None);
    }

    #[test]
    fn net_bytes_are_those_of_the_hardware() {
        let dir = std::env::temp_dir().join(format!("incus-ui-agent-net-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(NetBytes::default().read(&dir), None);
        let add = |name: &str, hardware: bool, rx: &str, tx: &str| {
            let one = dir.join("sys/class/net").join(name);
            std::fs::create_dir_all(one.join("statistics")).unwrap();
            if hardware {
                std::fs::create_dir(one.join("device")).unwrap();
            }
            std::fs::write(one.join("statistics/rx_bytes"), rx).unwrap();
            std::fs::write(one.join("statistics/tx_bytes"), tx).unwrap();
        };
        add("incusbr0", false, "100\n", "100\n");
        assert_eq!(NetBytes::default().read(&dir), None);
        add("enp1s0", true, "5000\n", "300\n");
        add("wlan0", true, "7\n", "1\n");
        add("broken", true, "x\n", "9\n");
        assert_eq!(NetBytes::default().read(&dir), Some((5007, 301)));

        let mut net = NetBytes::default();
        assert_eq!(net.read(&dir), Some((5007, 301)));
        assert_eq!(net.read(&dir), Some((5007, 301)));
        // One comes back from an instance, with all it ever counted.
        add("enp2s0", true, "900000\n", "0\n");
        assert_eq!(net.read(&dir), None);
        assert_eq!(net.read(&dir), Some((905_007, 301)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn os_release_prefers_pretty_name() {
        let dir = std::env::temp_dir().join(format!("incus-ui-agent-os-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("etc")).unwrap();
        std::fs::write(
            dir.join("etc/os-release"),
            "NAME=NixOS\nPRETTY_NAME=\"NixOS 26.05\"\n",
        )
        .unwrap();
        assert_eq!(os(&dir), "NixOS 26.05");
        std::fs::write(dir.join("etc/os-release"), "NAME=\"Debian\"\n").unwrap();
        assert_eq!(os(&dir), "Debian");
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(os(&dir), "unknown");
    }

    #[test]
    fn disk_of_root_is_sane() {
        let (total, used) = disk(Path::new("/")).unwrap();
        assert!(total > 0 && used <= total);
    }

    #[test]
    fn kernel_target_prefers_kernel_and_falls_back_to_kernel_modules() {
        let dir =
            std::env::temp_dir().join(format!("incus-ui-agent-kernel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sys = dir.join("run/current-system");
        std::fs::create_dir_all(&sys).unwrap();

        // Neither present.
        assert_eq!(kernel_target(&dir, "run/current-system"), None);

        // Modules only.
        std::os::unix::fs::symlink("/nix/store/mods-1", sys.join("kernel-modules")).unwrap();
        assert_eq!(
            kernel_target(&dir, "run/current-system").as_deref(),
            Some("/nix/store/mods-1")
        );

        // Both present: prefers `kernel`.
        std::os::unix::fs::symlink("/nix/store/kern-1", sys.join("kernel")).unwrap();
        assert_eq!(
            kernel_target(&dir, "run/current-system").as_deref(),
            Some("/nix/store/kern-1")
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn battery_reads_first_present_system_battery() {
        let dir = std::env::temp_dir().join(format!("incus-ui-agent-bat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(battery(&dir), None);

        let add = |name: &str, files: &[(&str, &str)]| {
            let one = dir.join("sys/class/power_supply").join(name);
            std::fs::create_dir_all(&one).unwrap();
            for (k, v) in files {
                std::fs::write(one.join(k), format!("{v}\n")).unwrap();
            }
        };
        // Non-battery supply, absent battery, and peripheral battery are skipped.
        add("AC", &[("type", "Mains"), ("online", "1")]);
        add(
            "BAT0",
            &[("type", "Battery"), ("present", "0"), ("capacity", "50")],
        );
        add(
            "hid-mouse",
            &[("type", "Battery"), ("scope", "Device"), ("capacity", "30")],
        );
        assert_eq!(battery(&dir), None);

        add(
            "bms",
            &[
                ("type", "Battery"),
                ("present", "1"),
                ("capacity", "84"),
                ("status", "Charging"),
            ],
        );
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 84,
                status: Some("Charging".to_owned()),
            })
        );

        std::fs::write(dir.join("sys/class/power_supply/bms/status"), "Unknown\n").unwrap();
        std::fs::write(dir.join("sys/class/power_supply/bms/capacity"), "105\n").unwrap();
        assert_eq!(
            battery(&dir),
            Some(Battery {
                percent: 100,
                status: None,
            })
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
