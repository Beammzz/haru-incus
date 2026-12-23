//! Host facts: `host.info`, the periodic stats and the `hello` fields. Every
//! path is read under `root` (`/` in production) so tests can use fixtures.

use std::ffi::CString;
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
fn disk(root: &Path) -> anyhow::Result<(u64, u64)> {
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
}
