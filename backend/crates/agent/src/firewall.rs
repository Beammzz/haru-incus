//! Automatically opens firewall ports for running instances' non-loopback
//! Incus `proxy` devices, similar to Docker's published ports.
//!
//! At runtime it detects whether the host uses `nftables` (checking NixOS's
//! `inet nixos-fw` table first) or `iptables`/`ip6tables` (checking `nixos-fw`
//! first), and keeps its own dedicated chain in sync every [`SYNC_EVERY`].

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::MissedTickBehavior;

use crate::incus::Incus;

/// How often the agent reconciles firewall rules against Incus.
pub const SYNC_EVERY: Duration = Duration::from_secs(10);

const INSTANCES_PATH: &str = "/1.0/instances?recursion=1&all-projects=true";
const NFT_TABLE: &str = "nixos-fw";
const NFT_CHAIN: &str = "incus-ui-proxy";
const IPT_CHAIN: &str = "INCUS_UI_PROXY";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Bind {
    /// `0.0.0.0`
    AnyV4,
    /// `::`
    AnyV6,
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

/// One host-side port forward, or one range of them, to accept in the firewall.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortRule {
    pub proto: Proto,
    pub bind: Bind,
    pub first: u16,
    /// The same as `first` for one port.
    pub last: u16,
}

impl PortRule {
    /// Its ports, with `to` between the ends of a range.
    fn ports(&self, to: char) -> String {
        if self.first == self.last {
            self.first.to_string()
        } else {
            format!("{}{to}{}", self.first, self.last)
        }
    }
}

/// Parse an Incus proxy `listen` address (e.g. `tcp:0.0.0.0:8080`,
/// `udp:[::]:5353`, `tcp:0.0.0.0:80,443,8000-8010`) into a [`PortRule`] for
/// each port or range. Nothing for non-TCP/UDP, port `0`, malformed values, or
/// loopback addresses (`127.0.0.0/8`, `::1`, and the first as IPv6).
pub fn parse_listen(listen: &str) -> Vec<PortRule> {
    parse(listen).unwrap_or_default()
}

fn parse(listen: &str) -> Option<Vec<PortRule>> {
    let (proto, rest) = listen.split_once(':')?;
    let proto = match proto.to_ascii_lowercase().as_str() {
        "tcp" => Proto::Tcp,
        "udp" => Proto::Udp,
        _ => return None,
    };
    let (addr_str, ports) = rest.rsplit_once(':')?;
    let addr_str = addr_str
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(addr_str);
    let ip: IpAddr = addr_str.parse().ok()?;
    if ip.to_canonical().is_loopback() {
        return None;
    }
    let bind = match ip {
        IpAddr::V4(v4) if v4.is_unspecified() => Bind::AnyV4,
        IpAddr::V4(v4) => Bind::V4(v4),
        IpAddr::V6(v6) if v6.is_unspecified() => Bind::AnyV6,
        IpAddr::V6(v6) => Bind::V6(v6),
    };
    let rule = |part: &str| {
        let (first, last) = part.split_once('-').unwrap_or((part, part));
        let (first, last) = (first.parse().ok()?, last.parse().ok()?);
        (0 < first && first <= last).then_some(PortRule {
            proto,
            bind,
            first,
            last,
        })
    };
    ports.split(',').map(rule).collect()
}

/// Extract all firewall rules needed for running instances in `instances` (the
/// JSON array returned by `GET /1.0/instances?recursion=1&all-projects=true`).
pub fn extract_ports(instances: &Value) -> BTreeSet<PortRule> {
    let mut rules = BTreeSet::new();
    let Some(list) = instances.as_array() else {
        return rules;
    };
    for instance in list {
        if instance["status"].as_str() != Some("Running") {
            continue;
        }
        let Some(devices) = instance["expanded_devices"].as_object() else {
            continue;
        };
        for device in devices.values() {
            if device["type"].as_str() != Some("proxy") {
                continue;
            }
            // Proxies bound inside the instance do not open a host port.
            if matches!(
                device["bind"].as_str(),
                Some("instance" | "guest" | "container")
            ) {
                continue;
            }
            let Some(listen) = device["listen"].as_str() else {
                continue;
            };
            rules.extend(parse_listen(listen));
        }
    }
    rules
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backend {
    /// NixOS nftables firewall (`inet nixos-fw`).
    NftablesNixos,
    /// NixOS iptables/ip6tables firewall (`nixos-fw`).
    IptablesNixos,
    /// Generic iptables/ip6tables (`INPUT`).
    IptablesInput,
}

async fn cmd_ok(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn cmd_output(program: &str, args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new(program).args(args).output().await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("{program} {} failed: {}", args.join(" "), stderr.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn detect_backend() -> Option<Backend> {
    if cmd_ok("nft", &["list", "table", "inet", NFT_TABLE]).await {
        return Some(Backend::NftablesNixos);
    }
    if cmd_ok("iptables", &["-w", "-nL", NFT_TABLE]).await {
        return Some(Backend::IptablesNixos);
    }
    if cmd_ok("iptables", &["-w", "-nL", "INPUT"]).await {
        return Some(Backend::IptablesInput);
    }
    None
}

/// Build the `nft -f -` script that replaces the rules inside our dedicated
/// chain in `inet nixos-fw`.
pub fn nft_script(rules: &BTreeSet<PortRule>) -> String {
    let mut s = String::new();
    s.push_str(&format!("add chain inet {NFT_TABLE} {NFT_CHAIN}\n"));
    s.push_str(&format!("flush chain inet {NFT_TABLE} {NFT_CHAIN}\n"));
    for rule in rules {
        let proto = rule.proto.as_str();
        let ports = rule.ports('-');
        let line = match rule.bind {
            Bind::AnyV4 => format!(
                "add rule inet {NFT_TABLE} {NFT_CHAIN} meta nfproto ipv4 {proto} dport {ports} accept\n"
            ),
            Bind::AnyV6 => format!(
                "add rule inet {NFT_TABLE} {NFT_CHAIN} meta nfproto ipv6 {proto} dport {ports} accept\n"
            ),
            Bind::V4(ip) => format!(
                "add rule inet {NFT_TABLE} {NFT_CHAIN} ip daddr {ip} {proto} dport {ports} accept\n"
            ),
            Bind::V6(ip) => format!(
                "add rule inet {NFT_TABLE} {NFT_CHAIN} ip6 daddr {ip} {proto} dport {ports} accept\n"
            ),
        };
        s.push_str(&line);
    }
    s
}

async fn apply_nft(rules: &BTreeSet<PortRule>) -> anyhow::Result<()> {
    // Pick `input-allow` when present (NixOS default), otherwise `input`.
    let parent = if cmd_ok("nft", &["list", "chain", "inet", NFT_TABLE, "input-allow"]).await {
        "input-allow"
    } else {
        "input"
    };
    let script = nft_script(rules);
    let mut child = Command::new("nft")
        .args(["-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        tokio::io::AsyncWriteExt::write_all(&mut stdin, script.as_bytes()).await?;
    }
    let out = child.wait_with_output().await?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        anyhow::bail!("nft -f - failed: {}", stderr.trim());
    }
    // Ensure a single jump rule into our chain exists at the top of `parent`.
    let listing = cmd_output("nft", &["list", "chain", "inet", NFT_TABLE, parent]).await?;
    if !listing.contains(&format!("jump {NFT_CHAIN}")) {
        let _ = cmd_output(
            "nft",
            &[
                "insert", "rule", "inet", NFT_TABLE, parent, "jump", NFT_CHAIN,
            ],
        )
        .await?;
    }
    Ok(())
}

async fn has_nft_jump() -> bool {
    for parent in ["input-allow", "input"] {
        if let Ok(listing) = cmd_output("nft", &["list", "chain", "inet", NFT_TABLE, parent]).await
            && listing.contains(&format!("jump {NFT_CHAIN}"))
        {
            return true;
        }
    }
    false
}

async fn apply_iptables_family(
    bin: &str,
    parent: &str,
    v6: bool,
    rules: &BTreeSet<PortRule>,
) -> anyhow::Result<()> {
    // Ensure our chain exists, then flush it.
    if !cmd_ok(bin, &["-w", "-nL", IPT_CHAIN]).await {
        cmd_output(bin, &["-w", "-N", IPT_CHAIN]).await?;
    }
    cmd_output(bin, &["-w", "-F", IPT_CHAIN]).await?;
    for rule in rules {
        let (matches_family, daddr) = match (v6, rule.bind) {
            (false, Bind::AnyV4) => (true, None),
            (false, Bind::V4(ip)) => (true, Some(ip.to_string())),
            (true, Bind::AnyV6) => (true, None),
            (true, Bind::V6(ip)) => (true, Some(ip.to_string())),
            _ => (false, None),
        };
        if !matches_family {
            continue;
        }
        let ports = rule.ports(':');
        let mut args = vec!["-w", "-A", IPT_CHAIN, "-p", rule.proto.as_str()];
        if let Some(ref addr) = daddr {
            args.push("-d");
            args.push(addr.as_str());
        }
        args.extend(["--dport", ports.as_str(), "-j", "ACCEPT"]);
        cmd_output(bin, &args).await?;
    }
    // Ensure jump from `parent` to our chain is present.
    if !cmd_ok(bin, &["-w", "-C", parent, "-j", IPT_CHAIN]).await {
        cmd_output(bin, &["-w", "-I", parent, "1", "-j", IPT_CHAIN]).await?;
    }
    Ok(())
}

/// Whether the rules for IPv6 are in place too.
async fn apply_iptables(parent: &str, rules: &BTreeSet<PortRule>) -> anyhow::Result<bool> {
    apply_iptables_family("iptables", parent, false, rules).await?;
    // IPv6 may be disabled on some hosts; log and continue if ip6tables fails.
    if !cmd_ok("ip6tables", &["-w", "-nL", parent]).await {
        return Ok(false);
    }
    let v6 = apply_iptables_family("ip6tables", parent, true, rules).await;
    if let Err(e) = &v6 {
        tracing::debug!("ip6tables firewall sync skipped: {e:#}");
    }
    Ok(v6.is_ok())
}

/// Whether the chain is still used: a firewall that is set up again forgets it.
/// That of IPv6 only if it was there.
async fn has_iptables_jump(parent: &str, v6: bool) -> bool {
    let jump = ["-w", "-C", parent, "-j", IPT_CHAIN];
    cmd_ok("iptables", &jump).await && (!v6 || cmd_ok("ip6tables", &jump).await)
}

/// What was written last.
#[derive(PartialEq)]
struct Synced {
    backend: Backend,
    rules: BTreeSet<PortRule>,
}

async fn sync_once(
    incus: &Incus,
    last: &mut Option<(Synced, bool)>,
    warned_no_fw: &mut bool,
) -> anyhow::Result<()> {
    let Some(backend) = detect_backend().await else {
        if !*warned_no_fw {
            tracing::warn!("auto-firewall: no supported nftables/iptables firewall found");
            *warned_no_fw = true;
        }
        return Ok(());
    };
    *warned_no_fw = false;

    let reply = incus
        .handle_request(json!({
            "method": "GET",
            "path": INSTANCES_PATH,
        }))
        .await
        .map_err(|e| anyhow::anyhow!("{}: {}", e.code, e.message))?;
    let status = reply["status"].as_u64().unwrap_or(0);
    if status >= 400 {
        anyhow::bail!("Incus returned HTTP {status} reading instances");
    }
    let metadata = &reply["body"]["metadata"];
    let desired = Synced {
        backend,
        rules: extract_ports(metadata),
    };
    let had_v6 = last.as_ref().is_some_and(|(_, v6)| *v6);

    let jump_ok = match backend {
        Backend::NftablesNixos => has_nft_jump().await,
        Backend::IptablesNixos => has_iptables_jump(NFT_TABLE, had_v6).await,
        Backend::IptablesInput => has_iptables_jump("INPUT", had_v6).await,
    };

    if jump_ok && last.as_ref().is_some_and(|(last, _)| *last == desired) {
        return Ok(());
    }

    let rules = &desired.rules;
    let v6 = match backend {
        Backend::NftablesNixos => apply_nft(rules).await.map(|()| true)?,
        Backend::IptablesNixos => apply_iptables(NFT_TABLE, rules).await?,
        Backend::IptablesInput => apply_iptables("INPUT", rules).await?,
    };
    tracing::info!(
        "auto-firewall ({backend:?}): synced {} port rule(s)",
        rules.len()
    );
    *last = Some((desired, v6));
    Ok(())
}

/// Run the automatic firewall sync loop forever.
pub async fn run(incus: Arc<Incus>) {
    let mut ticker = tokio::time::interval(SYNC_EVERY);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last = None;
    let mut warned_no_fw = false;
    let mut last_err = None::<String>;
    loop {
        ticker.tick().await;
        match sync_once(&incus, &mut last, &mut warned_no_fw).await {
            Ok(()) => last_err = None,
            Err(e) => {
                let msg = format!("{e:#}");
                if last_err.as_deref() != Some(msg.as_str()) {
                    tracing::warn!("auto-firewall sync failed: {msg}");
                    last_err = Some(msg);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_listen_addresses_and_skips_loopback_and_unix() {
        assert_eq!(
            parse_listen("tcp:0.0.0.0:8080"),
            [PortRule {
                proto: Proto::Tcp,
                bind: Bind::AnyV4,
                first: 8080,
                last: 8080,
            }]
        );
        assert_eq!(
            parse_listen("UDP:[::]:5353"),
            [PortRule {
                proto: Proto::Udp,
                bind: Bind::AnyV6,
                first: 5353,
                last: 5353,
            }]
        );
        assert_eq!(
            parse_listen("tcp:192.0.2.10:443"),
            [PortRule {
                proto: Proto::Tcp,
                bind: Bind::V4("192.0.2.10".parse().unwrap()),
                first: 443,
                last: 443,
            }]
        );
        assert_eq!(
            parse_listen("tcp:[2001:db8::1]:8443"),
            [PortRule {
                proto: Proto::Tcp,
                bind: Bind::V6("2001:db8::1".parse().unwrap()),
                first: 8443,
                last: 8443,
            }]
        );
        for skipped in [
            "tcp:127.0.0.1:8080",
            "tcp:127.0.1.1:8080",
            "tcp:[::1]:8080",
            "unix:/run/app.sock",
            "tcp:0.0.0.0:0",
            "icmp:0.0.0.0:80",
            "tcp:[::ffff:127.0.0.1]:8080",
            "tcp:0.0.0.0:80,0",
            "tcp:0.0.0.0:90-80",
            "tcp:0.0.0.0:80-",
            "bad",
        ] {
            assert_eq!(parse_listen(skipped), [], "{skipped}");
        }
    }

    #[test]
    fn lists_and_ranges_of_ports() {
        let rules = parse_listen("tcp:0.0.0.0:80,443,8000-8010");
        let ports: Vec<_> = rules.iter().map(|r| (r.first, r.last)).collect();
        assert_eq!(ports, [(80, 80), (443, 443), (8000, 8010)]);
        let script = nft_script(&rules.iter().copied().collect());
        assert!(script.contains("tcp dport 80 accept"), "{script}");
        assert!(script.contains("tcp dport 8000-8010 accept"), "{script}");
        assert_eq!(rules[2].ports(':'), "8000:8010");
    }

    #[test]
    fn extracts_only_running_host_bound_proxies() {
        let instances = json!([
            {
                "name": "web",
                "status": "Running",
                "expanded_devices": {
                    "port0": {"type": "proxy", "listen": "tcp:0.0.0.0:8080", "connect": "tcp:127.0.0.1:8080"},
                    "local": {"type": "proxy", "listen": "tcp:127.0.0.1:9000", "connect": "tcp:127.0.0.1:9000"},
                    "inside": {"type": "proxy", "bind": "instance", "listen": "tcp:0.0.0.0:7000", "connect": "tcp:127.0.0.1:7000"},
                    "disk": {"type": "disk", "path": "/"}
                }
            },
            {
                "name": "stopped",
                "status": "Stopped",
                "expanded_devices": {
                    "port0": {"type": "proxy", "listen": "tcp:0.0.0.0:8081", "connect": "tcp:127.0.0.1:8081"}
                }
            }
        ]);
        let rules = extract_ports(&instances);
        assert_eq!(rules.len(), 1);
        assert!(rules.contains(&PortRule {
            proto: Proto::Tcp,
            bind: Bind::AnyV4,
            first: 8080,
            last: 8080,
        }));
    }

    #[test]
    fn builds_nft_script_for_v4_and_v6() {
        let mut rules = BTreeSet::new();
        rules.insert(PortRule {
            proto: Proto::Tcp,
            bind: Bind::AnyV4,
            first: 8080,
            last: 8080,
        });
        rules.insert(PortRule {
            proto: Proto::Udp,
            bind: Bind::V6("2001:db8::1".parse().unwrap()),
            first: 5353,
            last: 5353,
        });
        let script = nft_script(&rules);
        assert!(script.contains("add chain inet nixos-fw incus-ui-proxy"));
        assert!(script.contains("flush chain inet nixos-fw incus-ui-proxy"));
        assert!(script.contains("meta nfproto ipv4 tcp dport 8080 accept"));
        assert!(script.contains("ip6 daddr 2001:db8::1 udp dport 5353 accept"));
    }
}
