//! The addresses of an instance, and which of them is the one to connect to.

use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

/// What an address of an instance is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkRole {
    /// The first IPv4 address on the first of its Incus NICs that has one.
    Main,
    /// Another one on an Incus NIC.
    Nic,
    /// On a point-to-point interface, such as WireGuard.
    Vpn,
    /// On a bridge a container runtime made inside the instance.
    Internal,
    Other,
}

/// An IPv4 address of an instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct InstanceNetwork {
    /// The interface, as the instance calls it.
    pub nic: String,
    pub address: String,
    pub role: NetworkRole,
}

#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Address {
    pub nic: String,
    /// `inet` or `inet6`.
    pub family: String,
    pub address: String,
    /// Never `main` for IPv6.
    #[schema(required = false)]
    pub role: NetworkRole,
}

/// A `nic` device of the instance's config.
struct Nic {
    /// Lowercase; `None` if Incus knows none (physical, ipvlan).
    mac: Option<String>,
    /// Its name in the guest, if the guest takes it over.
    name: String,
}

/// The global addresses of every interface but `lo`, in Incus's order, from a
/// record with its `state`.
pub fn addresses(record: &Value) -> Vec<Address> {
    let nics = nics(record);
    let mut all = Vec::new();
    // For each its Incus NIC's place, and whether it only shares the MAC with
    // that NIC, as a VLAN on it does.
    let mut ranks = Vec::new();
    let network = record["state"]["network"].as_object();
    for (name, info) in network.into_iter().flatten() {
        if name == "lo" {
            continue;
        }
        let rank = nics
            .iter()
            .position(|nic| nic.is(name, info))
            .map(|place| (place, nics[place].name != *name));
        let role = if rank.is_some() {
            NetworkRole::Nic
        } else if name == "docker0" || name.starts_with("br-") || name.starts_with("veth") {
            NetworkRole::Internal
        } else if info["type"] == "point-to-point" {
            NetworkRole::Vpn
        } else {
            NetworkRole::Other
        };
        for a in info["addresses"].as_array().into_iter().flatten() {
            if a["scope"] == "global"
                && let Some(address) = a["address"].as_str()
            {
                all.push(Address {
                    nic: name.clone(),
                    family: a["family"].as_str().unwrap_or_default().to_owned(),
                    address: address.to_owned(),
                    role,
                });
                ranks.push(rank);
            }
        }
    }
    let main = (0..all.len())
        .filter(|&i| all[i].family == "inet")
        .filter_map(|i| Some((ranks[i]?, i)))
        .min();
    if let Some((_, i)) = main {
        all[i].role = NetworkRole::Main;
    }
    all
}

/// The IPv4 ones of [`addresses`].
pub fn ipv4(record: &Value) -> Vec<InstanceNetwork> {
    addresses(record)
        .into_iter()
        .filter(|a| a.family == "inet")
        .map(|a| InstanceNetwork {
            nic: a.nic,
            address: a.address,
            role: a.role,
        })
        .collect()
}

/// Bytes the instance received and sent on its Incus NICs, from a record with
/// its `state`; `None` if none of them is known.
pub fn nic_bytes(record: &Value) -> Option<(u64, u64)> {
    let network = record["state"]["network"].as_object()?;
    nics(record)
        .iter()
        .filter_map(|nic| {
            network
                .iter()
                .filter(|(name, info)| nic.is(name, info))
                .filter_map(|(_, info)| {
                    let counters = &info["counters"];
                    let received = counters["bytes_received"].as_u64()?;
                    Some((received, counters["bytes_sent"].as_u64()?))
                })
                // A bridge or VLAN on the NIC shares its MAC, and what goes over
                // it goes over the NIC: only the one with the most is counted.
                .max_by_key(|(received, sent)| received + sent)
        })
        .reduce(|a, b| (a.0 + b.0, a.1 + b.1))
}

/// Profiles included, by device name.
fn nics(record: &Value) -> Vec<Nic> {
    let mut devices: Vec<_> = record["expanded_devices"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, device)| device["type"] == "nic")
        .collect();
    devices.sort_by_key(|(key, _)| *key);
    devices
        .into_iter()
        .map(|(key, device)| {
            let volatile = format!("volatile.{key}.hwaddr");
            let mac = [&device["hwaddr"], &record["config"][&volatile]]
                .into_iter()
                .find_map(|mac| mac.as_str().filter(|mac| !mac.is_empty()));
            Nic {
                mac: mac.map(str::to_ascii_lowercase),
                name: device["name"].as_str().unwrap_or(key).to_owned(),
            }
        })
        .collect()
}

impl Nic {
    /// Whether the guest's interface `name` is this one.
    fn is(&self, name: &str, info: &Value) -> bool {
        match &self.mac {
            Some(mac) => info["hwaddr"]
                .as_str()
                .is_some_and(|other| other.eq_ignore_ascii_case(mac)),
            None => self.name == name,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nic_bytes_count_each_nic_once() {
        let info = |mac: &str, n: u64| {
            json!({
                "hwaddr": mac,
                "counters": {"bytes_received": n, "bytes_sent": 1},
            })
        };
        let mut record = json!({
            "expanded_devices": {
                "eth0": {"type": "nic", "hwaddr": "00:16:3E:00:00:01"},
                "lan": {"type": "nic", "nictype": "physical", "name": "eth1"},
                "root": {"type": "disk"},
            },
            "state": {"network": {
                "br0": info("00:16:3e:00:00:01", 90),
                "enp5s0": info("00:16:3e:00:00:01", 100),
                "eth1": info("02:00:00:00:00:09", 1000),
                "wt0": info("", 5000),
                "lo": info("", 7000),
            }},
        });
        assert_eq!(nic_bytes(&record), Some((1100, 2)));
        record["state"]["network"] = Value::Null;
        assert_eq!(nic_bytes(&record), None);
    }

    const MAC: &str = "00:16:3e:00:00:01";

    fn nic(mac: &str, kind: &str, addresses: &[&str]) -> Value {
        let addresses: Vec<Value> = addresses
            .iter()
            .map(|a| {
                let family = if a.contains(':') { "inet6" } else { "inet" };
                json!({"family": family, "address": a, "scope": "global"})
            })
            .collect();
        json!({"hwaddr": mac, "type": kind, "addresses": addresses})
    }

    /// `(nic, address, role)` of an instance with one bridged `eth0`.
    fn roles(network: Value) -> Vec<(String, String, NetworkRole)> {
        roles_of(json!({
            "config": {"volatile.eth0.hwaddr": MAC},
            "expanded_devices": {
                "eth0": {"type": "nic", "name": "eth0", "network": "incusbr0"},
                "root": {"type": "disk", "path": "/"},
            },
            "state": {"network": network},
        }))
    }

    fn roles_of(record: Value) -> Vec<(String, String, NetworkRole)> {
        addresses(&record)
            .into_iter()
            .map(|a| (a.nic, a.address, a.role))
            .collect()
    }

    fn row(nic: &str, address: &str, role: NetworkRole) -> (String, String, NetworkRole) {
        (nic.into(), address.into(), role)
    }

    #[test]
    fn the_incus_nic_is_main_beside_docker_and_a_vpn() {
        let got = roles(json!({
            "br-4f2c81d0a9e3": nic("02:42:00:00:00:02", "broadcast", &["172.18.0.1"]),
            "docker0": nic("02:42:00:00:00:01", "broadcast", &["172.17.0.1"]),
            "enp5s0": nic(&MAC.to_uppercase(), "broadcast", &["2001:db8::1", "192.0.2.1", "192.0.2.2"]),
            "lo": nic("", "loopback", &["127.0.0.1"]),
            "tap3": nic("02:00:00:00:00:09", "broadcast", &["198.51.100.9"]),
            "wt0": nic("", "point-to-point", &["198.51.100.1"]),
        }));
        assert_eq!(
            got,
            [
                row("br-4f2c81d0a9e3", "172.18.0.1", NetworkRole::Internal),
                row("docker0", "172.17.0.1", NetworkRole::Internal),
                row("enp5s0", "2001:db8::1", NetworkRole::Nic),
                row("enp5s0", "192.0.2.1", NetworkRole::Main),
                row("enp5s0", "192.0.2.2", NetworkRole::Nic),
                row("tap3", "198.51.100.9", NetworkRole::Other),
                row("wt0", "198.51.100.1", NetworkRole::Vpn),
            ]
        );
    }

    #[test]
    fn a_bridge_with_the_nics_mac_is_the_nic() {
        let got = roles(json!({
            "br-lan": nic(MAC, "broadcast", &["192.0.2.1"]),
            "enp5s0": nic(MAC, "broadcast", &[]),
        }));
        assert_eq!(got, [row("br-lan", "192.0.2.1", NetworkRole::Main)]);
    }

    #[test]
    fn a_vlan_on_the_nic_comes_after_it() {
        let got = roles(json!({
            "eth0": nic(MAC, "broadcast", &["192.0.2.1"]),
            "dmz": nic(MAC, "broadcast", &["198.51.100.1"]),
        }));
        assert!(got.contains(&row("eth0", "192.0.2.1", NetworkRole::Main)));
        assert!(got.contains(&row("dmz", "198.51.100.1", NetworkRole::Nic)));
    }

    #[test]
    fn no_main_without_an_ipv4_on_an_incus_nic() {
        let got = roles(json!({
            "eth0": nic(MAC, "broadcast", &["2001:db8::1"]),
            "wt0": nic("", "point-to-point", &["198.51.100.1"]),
        }));
        assert_eq!(
            got,
            [
                row("eth0", "2001:db8::1", NetworkRole::Nic),
                row("wt0", "198.51.100.1", NetworkRole::Vpn),
            ]
        );
        // Stopped.
        assert_eq!(roles(Value::Null), []);
    }

    #[test]
    fn the_first_incus_nic_by_device_name_with_a_set_mac_or_a_name() {
        let mut record = json!({
            // The device's own MAC goes before the one Incus made.
            "config": {"volatile.b-lan.hwaddr": "00:16:3e:00:00:99"},
            "expanded_devices": {
                "a-port": {"type": "nic", "nictype": "physical", "name": "wan0", "parent": "enp1s0"},
                "b-lan": {"type": "nic", "network": "incusbr0", "hwaddr": MAC},
            },
            "state": {"network": {
                "eth1": nic(MAC, "broadcast", &["192.0.2.1"]),
                "wan0": nic("02:00:00:00:00:01", "broadcast", &["198.51.100.1"]),
            }},
        });
        assert_eq!(
            roles_of(record.clone()),
            [
                row("eth1", "192.0.2.1", NetworkRole::Nic),
                row("wan0", "198.51.100.1", NetworkRole::Main),
            ]
        );
        // The first has no address yet.
        record["state"]["network"]["wan0"]["addresses"] = json!([]);
        assert_eq!(
            roles_of(record),
            [row("eth1", "192.0.2.1", NetworkRole::Main)]
        );
    }
}
