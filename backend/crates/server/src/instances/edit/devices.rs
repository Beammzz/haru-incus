//! The changes the device forms make to a [`Draft`].

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde::Deserialize;
use serde_json::{Map, Value};
use utoipa::ToSchema;

use crate::instances::edit::draft::{Draft, strings};
use crate::oci::create::{PortProtocol, absolute, has_control, mount_path, valid_volume_name};

/// A device as Incus has it.
type Device = BTreeMap<String, String>;

/// A device as a form describes it.
#[derive(Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeviceSpec {
    /// The size of the root disk.
    #[schema(title = "RootDisk")]
    RootDisk {
        /// 1 to 65536. A VM's disk only grows.
        size_gib: u32,
    },
    /// A folder of the host. Needs a fresh TOTP.
    #[schema(title = "HostPath")]
    HostPath {
        /// The absolute path on the host.
        source: String,
        /// Where it is mounted in the instance.
        path: String,
        readonly: bool,
    },
    /// A network card.
    #[schema(title = "Nic")]
    Nic {
        /// A network of Incus, or a bridge of the host.
        network: String,
        /// Whether Incus manages the network.
        managed: bool,
        /// A fixed address, on a managed network only.
        #[schema(value_type = Option<String>, nullable = false)]
        ipv4: Option<Ipv4Addr>,
        #[schema(nullable = false)]
        mac: Option<String>,
    },
    /// A port of the host that leads to one of the instance.
    #[schema(title = "PortForward")]
    PortForward {
        protocol: PortProtocol,
        #[schema(value_type = String)]
        listen_address: IpAddr,
        listen_port: u16,
        connect_port: u16,
    },
    /// Needs a fresh TOTP.
    #[schema(title = "Gpu")]
    Gpu {
        /// The PCI address of one card; without it all of them.
        #[schema(nullable = false)]
        pci: Option<String>,
    },
    /// Incus's agent config drive (`source: agent:config`), for VMs.
    #[schema(title = "AgentDisk")]
    AgentDisk,
    /// Takes away a device that a profile gives.
    #[schema(title = "Removed")]
    Removed,
}

fn is_mac(text: &str) -> bool {
    let pair = |part: &str| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit());
    text.split(':').count() == 6 && text.split(':').all(pair)
}

/// Set the property, or drop it when the form leaves it empty.
fn put(device: &mut Device, key: &str, value: Option<String>) {
    match value {
        Some(value) => device.insert(key.into(), value),
        None => device.remove(key),
    };
}

/// The address a proxy connects to, without the port.
fn connect_host(connect: &str) -> Option<&str> {
    let (protocol, rest) = connect.split_once(':')?;
    let (host, _) = rest.rsplit_once(':')?;
    matches!(protocol, "tcp" | "udp").then_some(host)
}

impl DeviceSpec {
    /// What can be told without the instance. The message names the field.
    fn check(&self) -> Result<(), String> {
        let why = match self {
            Self::RootDisk { size_gib } => {
                (!(1..=65_536).contains(size_gib)).then_some("size_gib: 1 to 65536")
            }
            Self::HostPath { source, path, .. } => {
                if has_control(source, false) || !absolute(source) {
                    Some("source: not an absolute path without '..'")
                } else {
                    (!mount_path(path))
                        .then_some("path: not an absolute path below '/' without '..'")
                }
            }
            Self::Nic {
                network,
                managed,
                ipv4,
                mac,
            } => {
                if network.is_empty() || has_control(network, false) {
                    Some("network: not a network name")
                } else if ipv4.is_some() && !managed {
                    Some("ipv4: only on a managed network")
                } else {
                    let bad = mac.as_deref().is_some_and(|mac| !is_mac(mac));
                    bad.then_some("mac: not a MAC address")
                }
            }
            Self::PortForward {
                listen_port,
                connect_port,
                ..
            } => {
                if *listen_port == 0 {
                    Some("listen_port: port 0 isn't allowed")
                } else {
                    (*connect_port == 0).then_some("connect_port: port 0 isn't allowed")
                }
            }
            Self::Gpu { pci } => {
                let address = |pci: &str| {
                    !pci.is_empty()
                        && pci
                            .chars()
                            .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
                };
                let bad = pci.as_deref().is_some_and(|pci| !address(pci));
                bad.then_some("pci: not a PCI address")
            }
            Self::AgentDisk | Self::Removed => None,
        };
        why.map_or(Ok(()), |why| Err(why.into()))
    }

    /// Incus's type of the device.
    fn device_type(&self) -> &'static str {
        match self {
            Self::RootDisk { .. } | Self::HostPath { .. } | Self::AgentDisk => "disk",
            Self::Nic { .. } => "nic",
            Self::PortForward { .. } => "proxy",
            Self::Gpu { .. } => "gpu",
            Self::Removed => "none",
        }
    }

    /// Whether the form can start from `device`. A disk is three things, the
    /// root, a volume and a folder of the host, and none is changed into another.
    /// One of a host's file or block device has no path, and is none of them. A
    /// proxy that listens inside the instance goes the other way than a port
    /// forward, so it isn't one. A GPU form is of whole cards.
    fn edits(&self, device: &Device) -> bool {
        let text = |key: &str| device.get(key).map_or("", String::as_str);
        text("type") == self.device_type()
            && match self {
                Self::RootDisk { .. } => text("path") == "/",
                Self::HostPath { .. } => {
                    text("source").starts_with('/') && !matches!(text("path"), "" | "/")
                }
                Self::PortForward { .. } => matches!(text("bind"), "" | "host"),
                Self::Gpu { .. } => matches!(text("gputype"), "" | "physical"),
                Self::AgentDisk => text("source") == "agent:config",
                _ => true,
            }
    }

    /// `device` with what the form has.
    fn onto(&self, mut device: Device) -> Device {
        device.insert("type".into(), self.device_type().into());
        match self {
            Self::RootDisk { size_gib } => {
                device.insert("size".into(), format!("{size_gib}GiB"));
            }
            Self::HostPath {
                source,
                path,
                readonly,
            } => {
                device.insert("source".into(), source.clone());
                device.insert("path".into(), path.clone());
                put(&mut device, "readonly", readonly.then(|| "true".into()));
            }
            Self::Nic {
                network,
                managed,
                ipv4,
                mac,
            } => {
                if *managed {
                    device.remove("nictype");
                    device.remove("parent");
                    device.insert("network".into(), network.clone());
                } else {
                    device.remove("network");
                    device.insert("nictype".into(), "bridged".into());
                    device.insert("parent".into(), network.clone());
                }
                put(&mut device, "ipv4.address", ipv4.map(|ip| ip.to_string()));
                put(&mut device, "hwaddr", mac.clone());
            }
            Self::PortForward {
                protocol,
                listen_address,
                listen_port,
                connect_port,
            } => {
                let protocol = match protocol {
                    PortProtocol::Tcp => "tcp",
                    PortProtocol::Udp => "udp",
                };
                // Puts an IPv6 address in brackets.
                let listen = SocketAddr::new(*listen_address, *listen_port);
                // The form has no address inside: the one there is stays.
                let host = device.get("connect").and_then(|c| connect_host(c));
                let host = host.unwrap_or("127.0.0.1");
                let connect = format!("{protocol}:{host}:{connect_port}");
                device.insert("listen".into(), format!("{protocol}:{listen}"));
                device.insert("connect".into(), connect);
            }
            Self::Gpu { pci } => {
                // The other ways to pick cards: left, they would still count.
                for selector in ["id", "vendorid", "productid"] {
                    device.remove(selector);
                }
                put(&mut device, "pci", pci.clone());
            }
            Self::AgentDisk => {
                device.insert("source".into(), "agent:config".into());
            }
            Self::Removed => {}
        }
        device
    }
}

/// The device `name` that the form of `spec` starts from: the instance's own,
/// else the profile's, if the form edits that kind.
fn base(
    draft: &Draft,
    name: &str,
    spec: &DeviceSpec,
    inherited: &Map<String, Value>,
) -> Option<Device> {
    let own = draft.devices.get(name).cloned();
    let given = inherited.get(name).map(|device| strings(device).collect());
    let mut bases = own.into_iter().chain(given);
    bases.find(|device| spec.edits(device))
}

/// Whether `spec` is a folder of the host where neither the instance nor its
/// profiles have one of that name, so that [`set_device`] makes it anew.
pub fn adds_folder(
    draft: &Draft,
    name: &str,
    spec: &DeviceSpec,
    inherited: &Map<String, Value>,
) -> bool {
    matches!(spec, DeviceSpec::HostPath { .. }) && base(draft, name, spec, inherited).is_none()
}

/// Make the instance's own device `name` what `spec` says. It starts from the
/// instance's own device, else from the profile's, if the form edits that kind;
/// else the device is replaced whole. `inherited` are the devices the
/// instance's profiles give, by name.
pub fn set_device(
    draft: &mut Draft,
    name: &str,
    spec: &DeviceSpec,
    inherited: &Map<String, Value>,
) -> Result<(), String> {
    // Incus takes more in a name (`web:80`) than a new one gets here. Never a
    // line end: it is part of keys that Incus writes.
    let there = draft.devices.contains_key(name) || inherited.contains_key(name);
    if has_control(name, false) || !(there || valid_volume_name(name)) {
        return Err("name: not a device name".into());
    }
    spec.check()?;
    let base = base(draft, name, spec, inherited);
    // A size alone is no disk.
    if base.is_none() && matches!(spec, DeviceSpec::RootDisk { .. }) {
        return Err("name: not a root disk of the instance".into());
    }
    let device = spec.onto(base.unwrap_or_default());
    draft.devices.insert(name.into(), device);
    Ok(())
}

/// Take away the instance's own device; one of that name from a profile is back.
pub fn remove_device(draft: &mut Draft, name: &str) -> Result<(), String> {
    let removed = draft.devices.remove(name);
    removed.map(drop).ok_or_else(|| {
        "name: not a device of the instance itself; a profile's is taken away with `Removed`".into()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};

    use super::*;
    use crate::images::create::host_openings;
    use crate::instances::edit::draft::Draft;

    /// What the profiles give.
    fn inherited() -> Map<String, Value> {
        let devices = json!({
            "eth0": {"type": "nic", "name": "eth0", "network": "br0",
                     "security.acls": "web", "limits.ingress": "10Mbit"},
            "root": {"type": "disk", "path": "/", "pool": "default"},
        });
        devices.as_object().unwrap().clone()
    }

    /// A draft that has these devices of its own.
    fn draft(devices: Value) -> Draft {
        Draft::from_record(&json!({"devices": devices}))
    }

    /// The draft's own device, as JSON.
    fn own(draft: &Draft, name: &str) -> Value {
        json!(draft.devices.get(name))
    }

    /// `spec` as the device `name`, on a draft without devices of its own.
    fn made(name: &str, spec: &DeviceSpec) -> Value {
        let mut draft = Draft::default();
        assert_eq!(set_device(&mut draft, name, spec, &inherited()), Ok(()));
        own(&draft, name)
    }

    fn nic(network: &str, managed: bool) -> DeviceSpec {
        DeviceSpec::Nic {
            network: network.into(),
            managed,
            ipv4: None,
            mac: None,
        }
    }

    fn host_path(source: &str, path: &str, readonly: bool) -> DeviceSpec {
        DeviceSpec::HostPath {
            source: source.into(),
            path: path.into(),
            readonly,
        }
    }

    fn forward(listen_address: &str, listen_port: u16, connect_port: u16) -> DeviceSpec {
        DeviceSpec::PortForward {
            protocol: PortProtocol::Tcp,
            listen_address: listen_address.parse().unwrap(),
            listen_port,
            connect_port,
        }
    }

    /// That `spec` is refused with a message that has `why`, and changes nothing.
    fn refused(name: &str, spec: &DeviceSpec, why: &str) {
        let mut draft = draft(json!({"data": {"type": "disk", "pool": "default",
                                              "source": "data", "path": "/data"}}));
        let before = draft.clone();
        let error = set_device(&mut draft, name, spec, &inherited()).unwrap_err();
        assert!(error.contains(why), "{error}");
        assert_eq!(draft, before);
    }

    #[test]
    fn an_override_keeps_what_the_form_lacks() {
        assert_eq!(
            made("eth0", &nic("br1", true)),
            json!({"type": "nic", "name": "eth0", "network": "br1",
                   "security.acls": "web", "limits.ingress": "10Mbit"})
        );
    }

    #[test]
    fn an_owned_property_that_is_not_given_is_dropped() {
        let mut draft = draft(json!({"eth0": {
            "type": "nic", "network": "br0", "ipv4.address": "192.0.2.10",
            "hwaddr": "00:16:3e:00:00:01", "mtu": "1400",
        }}));
        assert_eq!(
            set_device(&mut draft, "eth0", &nic("br0", true), &inherited()),
            Ok(())
        );
        // The own device, not the profile's, is where it starts.
        assert_eq!(
            own(&draft, "eth0"),
            json!({"type": "nic", "network": "br0", "mtu": "1400"})
        );
    }

    #[test]
    fn a_nic_with_an_address_and_a_mac() {
        let spec = DeviceSpec::Nic {
            network: "br1".into(),
            managed: true,
            ipv4: Some("192.0.2.10".parse().unwrap()),
            mac: Some("00:16:3e:00:00:01".into()),
        };
        assert_eq!(
            made("eth1", &spec),
            json!({"type": "nic", "network": "br1", "ipv4.address": "192.0.2.10",
                   "hwaddr": "00:16:3e:00:00:01"})
        );
    }

    #[test]
    fn an_unmanaged_bridge() {
        let mut device = made("eth0", &nic("br1", false));
        assert_eq!(device["nictype"], "bridged");
        assert_eq!(device["parent"], "br1");
        assert_eq!(device.get("network"), None);
        assert_eq!(device["security.acls"], "web");

        // And back to a managed one.
        let mut draft = draft(json!({"eth0": device}));
        assert_eq!(
            set_device(&mut draft, "eth0", &nic("br0", true), &Map::new()),
            Ok(())
        );
        device = own(&draft, "eth0");
        assert_eq!(device["network"], "br0");
        assert_eq!(device.get("nictype"), None);
        assert_eq!(device.get("parent"), None);
    }

    #[test]
    fn bad_nics_are_refused() {
        let with = |ipv4: Option<&str>, mac: Option<&str>, managed| DeviceSpec::Nic {
            network: "br0".into(),
            managed,
            ipv4: ipv4.map(|ip| ip.parse().unwrap()),
            mac: mac.map(str::to_owned),
        };
        refused("eth0", &nic("", true), "network");
        refused("eth0", &nic("br0\nlxc.hook.start=x", true), "network");
        refused("eth0", &with(Some("192.0.2.10"), None, false), "ipv4");
        for mac in [
            "",
            "00:16:3e:00:00",
            "00:16:3e:00:00:0g",
            "00:16:3e:00:00:001",
        ] {
            refused("eth0", &with(None, Some(mac), true), "mac");
        }
    }

    #[test]
    fn root_disk_size() {
        let spec = DeviceSpec::RootDisk { size_gib: 30 };
        assert_eq!(
            made("root", &spec),
            json!({"type": "disk", "path": "/", "pool": "default", "size": "30GiB"})
        );
        // No root disk of that name: none at all, or a volume.
        refused("disk", &spec, "root disk");
        refused("data", &spec, "root disk");
        let mut bare = Draft::default();
        assert!(set_device(&mut bare, "root", &spec, &Map::new()).is_err());
        assert_eq!(bare, Draft::default());
        for size_gib in [0, 65_537] {
            refused("root", &DeviceSpec::RootDisk { size_gib }, "size_gib");
        }
    }

    #[test]
    fn a_folder_of_the_host() {
        assert_eq!(
            made("srv", &host_path("/srv/web", "/var/www", true)),
            json!({"type": "disk", "source": "/srv/web", "path": "/var/www",
                   "readonly": "true"})
        );

        let mut folder = draft(json!({"srv": {"type": "disk", "source": "/srv/web",
                                              "path": "/a", "readonly": "true",
                                              "shift": "true"}}));
        let spec = host_path("/srv/web", "/b", false);
        assert_eq!(set_device(&mut folder, "srv", &spec, &Map::new()), Ok(()));
        assert_eq!(
            own(&folder, "srv"),
            json!({"type": "disk", "source": "/srv/web", "path": "/b", "shift": "true"})
        );

        for source in ["srv", "/srv/../etc", "/srv\nx"] {
            refused("srv", &host_path(source, "/a", false), "source");
        }
        for path in ["a", "/", "/a/../b", "/a\nx"] {
            refused("srv", &host_path("/srv", path, false), "path");
        }
    }

    /// An ISO or a block device of the host is a disk with no path: the folder
    /// form can't hold it, so it doesn't start from it.
    #[test]
    fn a_disk_without_a_path_is_no_folder() {
        for source in ["/srv/disc.iso", "/dev/sdb"] {
            let disk = json!({"type": "disk", "source": source, "boot.priority": "10"});
            let mut draft = draft(json!({ "cd": disk }));
            let spec = host_path("/srv", "/data", false);
            assert!(adds_folder(&draft, "cd", &spec, &Map::new()), "{source}");
            assert_eq!(set_device(&mut draft, "cd", &spec, &Map::new()), Ok(()));
            assert_eq!(
                own(&draft, "cd"),
                json!({"type": "disk", "source": "/srv", "path": "/data"}),
                "{source}"
            );
        }
    }

    /// The GPU form is that of whole cards: a slice or a virtual function has
    /// settings that only mean something with its `gputype`.
    #[test]
    fn a_part_of_a_gpu_is_not_edited_by_the_form() {
        let all = DeviceSpec::Gpu { pci: None };
        for gputype in ["mdev", "mig", "sriov"] {
            let part = json!({"type": "gpu", "gputype": gputype, "mdev": "x"});
            let mut draft = draft(json!({ "gpu": part }));
            assert_eq!(set_device(&mut draft, "gpu", &all, &Map::new()), Ok(()));
            assert_eq!(own(&draft, "gpu"), json!({"type": "gpu"}), "{gputype}");
        }
        let whole = json!({"type": "gpu", "gputype": "physical", "mode": "0660"});
        let mut draft = draft(json!({"gpu": whole.clone()}));
        assert_eq!(set_device(&mut draft, "gpu", &all, &Map::new()), Ok(()));
        assert_eq!(own(&draft, "gpu"), whole);
    }

    /// Incus takes names that a new device can't be given here: one that is
    /// there can still be changed, overridden and taken away.
    #[test]
    fn a_device_that_is_there_keeps_its_name() {
        let gpu = DeviceSpec::Gpu { pci: None };
        let given = json!({"web:80": {"type": "gpu"}});
        let given = given.as_object().unwrap();
        for spec in [&gpu, &DeviceSpec::Removed] {
            let mut mine = draft(json!({"web:80": {"type": "gpu"}}));
            assert_eq!(set_device(&mut mine, "web:80", spec, &Map::new()), Ok(()));
            let mut theirs = Draft::default();
            assert_eq!(set_device(&mut theirs, "web:80", spec, given), Ok(()));
            assert_eq!(theirs.devices.keys().collect::<Vec<_>>(), ["web:80"]);
        }
        // Never one that ends a line, whoever has it.
        let mut odd = draft(json!({"a\nb": {"type": "gpu"}}));
        assert!(set_device(&mut odd, "a\nb", &gpu, &Map::new()).is_err());
    }

    #[test]
    fn another_type_replaces_the_device() {
        // A volume is not a folder of the host: its pool must not stay.
        let mut volume = draft(json!({"data": {"type": "disk", "pool": "default",
                                               "source": "data", "path": "/data"}}));
        let spec = host_path("/srv", "/data", false);
        assert_eq!(set_device(&mut volume, "data", &spec, &Map::new()), Ok(()));
        assert_eq!(
            own(&volume, "data"),
            json!({"type": "disk", "source": "/srv", "path": "/data"})
        );
        assert_eq!(
            made("eth0", &DeviceSpec::Gpu { pci: None }),
            json!({"type": "gpu"})
        );
    }

    #[test]
    fn a_port_forward() {
        assert_eq!(
            made("web", &forward("0.0.0.0", 8080, 80)),
            json!({"type": "proxy", "listen": "tcp:0.0.0.0:8080",
                   "connect": "tcp:127.0.0.1:80"})
        );
        let udp = DeviceSpec::PortForward {
            protocol: PortProtocol::Udp,
            listen_address: "2001:db8::1".parse().unwrap(),
            listen_port: 53,
            connect_port: 5353,
        };
        assert_eq!(
            made("dns", &udp),
            json!({"type": "proxy", "listen": "udp:[2001:db8::1]:53",
                   "connect": "udp:127.0.0.1:5353"})
        );
        refused("web", &forward("0.0.0.0", 0, 80), "listen_port");
        refused("web", &forward("0.0.0.0", 80, 0), "connect_port");
    }

    #[test]
    fn a_port_forward_keeps_where_it_connects() {
        for (before, after) in [
            ("tcp:192.0.2.5:80", "tcp:192.0.2.5:81"),
            ("tcp:[2001:db8::5]:80", "tcp:[2001:db8::5]:81"),
            ("unix:/run/app.sock", "tcp:127.0.0.1:81"),
        ] {
            let mut draft = draft(json!({"web": {
                "type": "proxy", "listen": "tcp:0.0.0.0:80", "connect": before,
                "nat": "true",
            }}));
            let spec = forward("192.0.2.1", 8080, 81);
            assert_eq!(set_device(&mut draft, "web", &spec, &Map::new()), Ok(()));
            assert_eq!(
                own(&draft, "web"),
                json!({"type": "proxy", "listen": "tcp:192.0.2.1:8080",
                       "connect": after, "nat": "true"})
            );
        }
    }

    /// A proxy that listens inside the instance goes the other way: nothing of
    /// it is part of the forward the form describes.
    #[test]
    fn a_port_forward_replaces_a_proxy_that_listens_inside() {
        let forwarded = |bind: &str| {
            json!({"type": "proxy", "bind": bind, "listen": "unix:/run/agent.sock",
                   "connect": "tcp:192.0.2.5:22", "uid": "1000", "gid": "1000",
                   "mode": "0600"})
        };
        let spec = forward("0.0.0.0", 8080, 80);
        let new = json!({"type": "proxy", "listen": "tcp:0.0.0.0:8080",
                         "connect": "tcp:127.0.0.1:80"});
        // `guest` and `container` are Incus's old names for `instance`.
        for bind in ["instance", "guest", "container"] {
            let mut own_one = draft(json!({"ssh": forwarded(bind)}));
            assert_eq!(set_device(&mut own_one, "ssh", &spec, &Map::new()), Ok(()));
            assert_eq!(own(&own_one, "ssh"), new, "own, {bind}");

            let given = json!({"ssh": forwarded(bind)});
            let mut none = Draft::default();
            let given = given.as_object().unwrap();
            assert_eq!(set_device(&mut none, "ssh", &spec, given), Ok(()));
            assert_eq!(own(&none, "ssh"), new, "inherited, {bind}");
        }

        // `host` says what no `bind` does: it is edited, and stays.
        let mut on_host = draft(json!({"ssh": {
            "type": "proxy", "bind": "host", "listen": "tcp:0.0.0.0:22",
            "connect": "tcp:192.0.2.5:22",
        }}));
        assert_eq!(set_device(&mut on_host, "ssh", &spec, &Map::new()), Ok(()));
        assert_eq!(
            own(&on_host, "ssh"),
            json!({"type": "proxy", "bind": "host", "listen": "tcp:0.0.0.0:8080",
                   "connect": "tcp:192.0.2.5:80"})
        );
    }

    /// `id`, `vendorid` and `productid` pick cards, as `pci` does.
    #[test]
    fn a_gpu_form_replaces_how_the_cards_are_picked() {
        let selected = json!({"type": "gpu", "id": "0", "vendorid": "10de",
                              "productid": "2204", "mode": "0660"});
        for (pci, expected) in [
            (None, json!({"type": "gpu", "mode": "0660"})),
            (
                Some("0000:01:00.0"),
                json!({"type": "gpu", "pci": "0000:01:00.0", "mode": "0660"}),
            ),
        ] {
            let mut draft = draft(json!({ "gpu": selected.clone() }));
            let spec = DeviceSpec::Gpu {
                pci: pci.map(str::to_owned),
            };
            assert_eq!(set_device(&mut draft, "gpu", &spec, &Map::new()), Ok(()));
            assert_eq!(own(&draft, "gpu"), expected, "{pci:?}");
        }
    }

    #[test]
    fn a_gpu() {
        let one = DeviceSpec::Gpu {
            pci: Some("0000:01:00.0".into()),
        };
        assert_eq!(
            made("gpu", &one),
            json!({"type": "gpu", "pci": "0000:01:00.0"})
        );
        let mut draft = draft(json!({"gpu": {"type": "gpu", "pci": "0000:01:00.0",
                                             "mode": "0660"}}));
        let all = DeviceSpec::Gpu { pci: None };
        assert_eq!(set_device(&mut draft, "gpu", &all, &Map::new()), Ok(()));
        assert_eq!(own(&draft, "gpu"), json!({"type": "gpu", "mode": "0660"}));
        for pci in ["", "01:00.0\nx"] {
            let pci = Some(pci.to_owned());
            refused("gpu", &DeviceSpec::Gpu { pci }, "pci");
        }
    }

    #[test]
    fn removed_hides_a_profile_device() {
        let mut draft = Draft::default();
        let why = remove_device(&mut draft, "eth0").unwrap_err();
        assert!(why.contains("`Removed`"), "{why}");

        let removed = DeviceSpec::Removed;
        assert_eq!(
            set_device(&mut draft, "eth0", &removed, &inherited()),
            Ok(())
        );
        assert_eq!(own(&draft, "eth0"), json!({"type": "none"}));

        // Without the own one, the profile's is back.
        assert_eq!(remove_device(&mut draft, "eth0"), Ok(()));
        assert_eq!(draft, Draft::default());

        // Set again after it was hidden, it is the profile's with the change.
        assert_eq!(
            set_device(&mut draft, "eth0", &removed, &inherited()),
            Ok(())
        );
        let spec = nic("br1", true);
        assert_eq!(set_device(&mut draft, "eth0", &spec, &inherited()), Ok(()));
        assert_eq!(own(&draft, "eth0")["security.acls"], "web");
    }

    #[test]
    fn device_names() {
        let gpu = DeviceSpec::Gpu { pci: None };
        let longest = "a".repeat(63);
        for name in ["a", "0", "eth0.1_b-c", longest.as_str()] {
            made(name, &gpu);
        }
        let long = "a".repeat(64);
        for name in ["", ".a", "-a", "_a", "a b", "a/b", "é", long.as_str()] {
            refused(name, &gpu, "device name");
        }
    }

    /// The forms give what the rule for a fresh code reads.
    #[test]
    fn what_a_form_makes_is_judged_by_the_rule_for_the_host() {
        let opens = |name: &str, spec: &DeviceSpec| {
            let devices = json!({ name: made(name, spec) });
            !host_openings(&json!({}), &devices).is_empty()
        };
        assert!(opens("srv", &host_path("/srv", "/srv", true)));
        assert!(opens("gpu", &DeviceSpec::Gpu { pci: None }));
        assert!(!opens("eth0", &nic("br1", true)));
        assert!(!opens("eth0", &nic("br1", false)));
        assert!(!opens("web", &forward("0.0.0.0", 8080, 80)));
        assert!(!opens("root", &DeviceSpec::RootDisk { size_gib: 30 }));
        assert!(!opens("agent", &DeviceSpec::AgentDisk));
        assert_eq!(
            made("agent", &DeviceSpec::AgentDisk),
            json!({"type": "disk", "source": "agent:config"})
        );
        assert!(!opens("eth0", &DeviceSpec::Removed));
    }

    #[test]
    fn specs_are_read_from_json() {
        for body in [
            json!({"kind": "root_disk", "size_gib": 30}),
            json!({"kind": "host_path", "source": "/a", "path": "/a", "readonly": false}),
            json!({"kind": "nic", "network": "br0", "managed": true}),
            json!({"kind": "port_forward", "protocol": "udp", "listen_address": "192.0.2.1",
                   "listen_port": 1, "connect_port": 2}),
            json!({"kind": "gpu"}),
            json!({"kind": "agent_disk"}),
            json!({"kind": "removed"}),
        ] {
            let spec: Result<DeviceSpec, _> = serde_json::from_value(body.clone());
            assert!(spec.is_ok(), "{body}");
        }
    }
}
