//! The simplestreams product list of the image server, and which of its
//! images fit a host.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::fetch::FetchError;

/// A row of the image list.
#[derive(Debug, Serialize, ToSchema)]
pub struct LinuxImage {
    /// What to create it from.
    pub alias: String,
    pub os: String,
    pub release: String,
    /// The release's number, when `release` is a name (`13` for `trixie`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub variant: String,
    /// All its aliases.
    pub search: Vec<String>,
    /// Can be a container.
    pub container: bool,
    /// Can be a virtual machine.
    pub vm: bool,
    /// The same image with cloud-init.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_alias: Option<String>,
}

/// An image of one architecture.
pub struct Product {
    pub container: bool,
    pub vm: bool,
    /// A `cloud` or `cloud+X` variant, which has cloud-init.
    pub cloud: bool,
    /// `requirements` from the image list (`secureboot`, `cdrom_agent`, ...).
    pub requirements: BTreeMap<String, String>,
    arch: String,
    aliases: Vec<String>,
    os: String,
    release: String,
    variant: String,
}

pub struct Catalog {
    /// In the order of the rows.
    products: Vec<Product>,
}

/// The fields read from a product.
#[derive(Deserialize)]
struct Entry {
    aliases: String,
    arch: String,
    os: String,
    release: String,
    variant: String,
    #[serde(default)]
    requirements: BTreeMap<String, Value>,
    versions: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Version {
    items: BTreeMap<String, Item>,
}

#[derive(Deserialize)]
struct Item {
    ftype: String,
}

/// The catalog of `streams/v1/images.json`. A product that doesn't parse, or
/// can be neither a container nor a VM, is left out. A list with none left is
/// refused, so it never replaces a good one.
pub fn parse(json: &[u8]) -> Result<Catalog, FetchError> {
    #[derive(Deserialize)]
    struct List {
        products: BTreeMap<String, Value>,
    }
    let list: List = serde_json::from_slice(json).map_err(|err| {
        tracing::warn!("image list: {err}");
        FetchError::BadReply
    })?;
    let listed = list.products.len();
    let mut products: Vec<Product> = list.products.into_values().filter_map(product).collect();
    let skipped = listed - products.len();
    if skipped > 0 {
        tracing::warn!("image list: {skipped} of {listed} products skipped");
    }
    if products.is_empty() {
        tracing::warn!("image list: no image in it");
        return Err(FetchError::BadReply);
    }
    products.sort_by_cached_key(|p| {
        // `None` is less than any number, so reversed it comes last.
        let number = Reverse(number(p.version().unwrap_or(&p.release)));
        let special = !(p.variant == "default" || p.variant.starts_with("default+"));
        (
            p.os.clone(),
            number,
            p.release.clone(),
            special,
            p.variant.clone(),
        )
    });
    Ok(Catalog { products })
}

fn product(value: Value) -> Option<Product> {
    let mut entry: Entry = serde_json::from_value(value).ok()?;
    // Version names are dates, so the last one is the newest.
    let (_, newest) = entry.versions.pop_last()?;
    let version: Version = serde_json::from_value(newest).ok()?;
    let has = |ftype: &str| version.items.values().any(|item| item.ftype == ftype);
    let (container, vm) = (has("squashfs") || has("root.tar.xz"), has("disk-kvm.img"));
    let aliases: Vec<String> = entry
        .aliases
        .split(',')
        .filter(|alias| !alias.is_empty())
        .map(str::to_owned)
        .collect();
    if aliases.is_empty() || !(container || vm) {
        return None;
    }
    let requirements = entry
        .requirements
        .into_iter()
        .filter_map(|(k, v)| Some((k, v.as_str()?.to_owned())))
        .collect();
    Some(Product {
        container,
        vm,
        cloud: entry.variant == "cloud" || entry.variant.starts_with("cloud+"),
        requirements,
        arch: entry.arch,
        aliases,
        os: entry.os,
        release: entry.release,
        variant: entry.variant,
    })
}

/// The numbers a name starts with: `[10]` for `10-Stream`.
fn number(name: &str) -> Option<Vec<u64>> {
    let end = name
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(name.len());
    let parts: Vec<u64> = name[..end]
        .split('.')
        .filter_map(|part| part.parse().ok())
        .collect();
    (!parts.is_empty()).then_some(parts)
}

fn starts_with_digit(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_digit())
}

/// The image server's name for what an agent reports.
pub(super) fn server_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        "armv7l" | "arm" => Some("armhf"),
        _ => None,
    }
}

impl Product {
    fn version(&self) -> Option<&str> {
        if starts_with_digit(&self.release) {
            return None;
        }
        // Aliases are `os/release[/variant]`.
        let mut releases = self.aliases.iter().filter_map(|a| a.split('/').nth(1));
        releases.find(|release| starts_with_digit(release))
    }
}

impl Catalog {
    fn of_arch<'a>(&'a self, arch: &str) -> impl Iterator<Item = &'a Product> + Clone {
        let arch = server_arch(arch);
        let fits = move |p: &&Product| Some(p.arch.as_str()) == arch;
        self.products.iter().filter(fits)
    }

    /// The rows for a host of this architecture. A cloud variant is no row but
    /// the `cloud_alias` of the image it extends.
    pub fn for_arch(&self, arch: &str) -> Vec<LinuxImage> {
        let images = self.of_arch(arch);
        let rows = images.clone().filter(|p| !p.cloud);
        rows.map(|p| {
            let cloud = p
                .variant
                .strip_prefix("default")
                .map(|rest| format!("cloud{rest}"));
            let cloud_alias = images
                .clone()
                .find(|c| {
                    Some(&c.variant) == cloud.as_ref() && c.os == p.os && c.release == p.release
                })
                .map(|c| c.aliases[0].clone());
            LinuxImage {
                alias: p.aliases[0].clone(),
                os: p.os.clone(),
                release: p.release.clone(),
                version: p.version().map(str::to_owned),
                variant: p.variant.clone(),
                search: p.aliases.clone(),
                container: p.container,
                vm: p.vm,
                cloud_alias,
            }
        })
        .collect()
    }

    /// The image of this architecture that has `alias`, cloud variants included.
    pub fn find(&self, arch: &str, alias: &str) -> Option<&Product> {
        self.of_arch(arch)
            .find(|p| p.aliases.iter().any(|a| a == alias))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// A product as the server lists it, whose newest version has `ftypes`.
    fn product(aliases: &str, os: &str, release: &str, variant: &str, ftypes: &[&str]) -> Value {
        let items = |ftypes: &[&str]| -> Value {
            let items: serde_json::Map<String, Value> = ftypes
                .iter()
                .map(|f| (f.to_string(), json!({"ftype": f, "size": 1})))
                .collect();
            json!({"items": items})
        };
        json!({
            "aliases": aliases, "arch": "amd64", "os": os, "release": release,
            "release_title": release, "requirements": {}, "variant": variant,
            // The older one counts for nothing.
            "versions": {
                "20261218_01:52": items(ftypes),
                "20261217_03:04": items(&["squashfs", "disk-kvm.img"]),
            },
        })
    }

    const BOTH: &[&str] = &["incus.tar.xz", "root.tar.xz", "squashfs", "disk-kvm.img"];
    const VM: &[&str] = &["incus.tar.xz", "disk-kvm.img"];

    fn catalog(products: &[Value]) -> Catalog {
        let products: serde_json::Map<String, Value> = products
            .iter()
            .enumerate()
            .map(|(n, p)| (n.to_string(), p.clone()))
            .collect();
        let list = json!({"content_id": "images", "format": "products:1.0", "products": products});
        parse(list.to_string().as_bytes()).unwrap()
    }

    fn debian(release: &str, number: &str, variant: &str) -> Value {
        let aliases = format!(
            "debian/{release}/{variant},debian/{number}/{variant},debian/{release},debian/{number}"
        );
        product(&aliases, "Debian", release, variant, BOTH)
    }

    fn freebsd(variant: &str) -> Value {
        let aliases = format!("freebsd/15.1/{variant}");
        product(&aliases, "Freebsd", "15.1", variant, VM)
    }

    fn rows(catalog: &Catalog) -> Vec<String> {
        let rows = catalog.for_arch("x86_64");
        rows.into_iter().map(|i| i.alias).collect()
    }

    #[test]
    fn debian_has_name_and_version() {
        let catalog = catalog(&[
            debian("trixie", "13", "default"),
            debian("trixie", "13", "cloud"),
        ]);
        let images = catalog.for_arch("x86_64");
        let [image] = &images[..] else {
            panic!("{images:?}");
        };
        assert_eq!(image.alias, "debian/trixie/default");
        assert_eq!(image.os, "Debian");
        assert_eq!(image.release, "trixie");
        assert_eq!(image.version.as_deref(), Some("13"));
        assert_eq!(image.variant, "default");
        assert_eq!(
            image.search,
            [
                "debian/trixie/default",
                "debian/13/default",
                "debian/trixie",
                "debian/13"
            ]
        );
        assert!(image.container && image.vm);
        assert_eq!(image.cloud_alias.as_deref(), Some("debian/trixie/cloud"));
    }

    #[test]
    fn cloud_variants_are_not_rows() {
        let catalog = catalog(&[
            debian("trixie", "13", "default"),
            debian("trixie", "13", "cloud"),
        ]);
        assert_eq!(rows(&catalog), ["debian/trixie/default"]);
        let cloud = catalog.find("x86_64", "debian/trixie/cloud").unwrap();
        assert!(cloud.cloud && cloud.container && cloud.vm);
        assert!(!catalog.find("x86_64", "debian/13").unwrap().cloud);
        assert!(catalog.find("aarch64", "debian/13").is_none());
        assert!(catalog.find("x86_64", "debian/12").is_none());
    }

    #[test]
    fn requirements_are_read() {
        let mut alpine = debian("trixie", "13", "default");
        alpine["requirements"] = json!({"secureboot": "false", "cdrom_agent": "true", "n": 1});
        let catalog = catalog(&[alpine]);
        let found = catalog.find("x86_64", "debian/13").unwrap();
        assert_eq!(
            found.requirements.get("secureboot").map(String::as_str),
            Some("false")
        );
        assert_eq!(
            found.requirements.get("cdrom_agent").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn freebsd_zfs_pairs_with_its_cloud() {
        let catalog = catalog(&[
            freebsd("default+zfs"),
            freebsd("cloud+ufs"),
            freebsd("cloud+zfs"),
            freebsd("default+ufs"),
        ]);
        let pairs: Vec<_> = catalog
            .for_arch("x86_64")
            .into_iter()
            .map(|i| (i.variant, i.cloud_alias.unwrap()))
            .collect();
        let pair = |v: &str, cloud: &str| (v.to_owned(), format!("freebsd/15.1/{cloud}"));
        assert_eq!(
            pairs,
            [
                pair("default+ufs", "cloud+ufs"),
                pair("default+zfs", "cloud+zfs")
            ]
        );
    }

    #[test]
    fn desktop_is_vm_only() {
        let catalog = catalog(&[
            product("ubuntu/noble/desktop", "Ubuntu", "noble", "desktop", VM),
            product(
                "ubuntu/noble/openrc",
                "Ubuntu",
                "noble",
                "openrc",
                &["root.tar.xz"],
            ),
            product("ubuntu/noble", "Ubuntu", "noble", "default", &["squashfs"]),
            product(
                "ubuntu/noble/none",
                "Ubuntu",
                "noble",
                "none",
                &["incus.tar.xz"],
            ),
        ]);
        let got: Vec<_> = catalog
            .for_arch("x86_64")
            .into_iter()
            .map(|i| (i.variant, i.container, i.vm))
            .collect();
        let row = |v: &str, container, vm| (v.to_owned(), container, vm);
        assert_eq!(
            got,
            [
                row("default", true, false),
                row("desktop", false, true),
                row("openrc", true, false)
            ]
        );
        assert!(catalog.find("x86_64", "ubuntu/noble/none").is_none());
    }

    #[test]
    fn ten_is_newer_than_nine() {
        let image = |os: &str, release: &str, variant: &str| {
            let alias = format!("{os}/{release}/{variant}");
            product(&alias, os, release, variant, BOTH)
        };
        let catalog = catalog(&[
            image("Centos", "9-Stream", "default"),
            image("Alpine", "edge", "default"),
            image("Centos", "10-Stream", "tinycloud"),
            image("Alpine", "3.9", "default"),
            debian("bookworm", "12", "default"),
            image("Centos", "10-Stream", "default"),
            image("Alpine", "3.25", "default"),
            debian("trixie", "13", "default"),
        ]);
        assert_eq!(
            rows(&catalog),
            [
                "Alpine/3.25/default",
                "Alpine/3.9/default",
                "Alpine/edge/default",
                "Centos/10-Stream/default",
                "Centos/10-Stream/tinycloud",
                "Centos/9-Stream/default",
                "debian/trixie/default",
                "debian/bookworm/default",
            ]
        );
    }

    #[test]
    fn a_bad_product_is_skipped() {
        let mut no_alias = debian("forky", "14", "default");
        no_alias["aliases"] = "".into();
        let mut no_os = debian("forky", "14", "default");
        no_os.as_object_mut().unwrap().remove("os");
        let mut bad_items = debian("forky", "14", "default");
        bad_items["versions"]["20261218_01:52"]["items"] = 7.into();
        let mut no_versions = debian("forky", "14", "default");
        no_versions["versions"] = json!({});
        let catalog = catalog(&[
            no_alias,
            no_os,
            bad_items,
            no_versions,
            json!("nonsense"),
            debian("trixie", "13", "default"),
        ]);
        assert_eq!(rows(&catalog), ["debian/trixie/default"]);
    }

    #[test]
    fn a_list_without_any_image_is_bad() {
        for list in ["", "{}", r#"{"products": {}}"#, r#"{"products": {"a": 1}}"#] {
            assert_eq!(
                parse(list.as_bytes()).err(),
                Some(FetchError::BadReply),
                "{list}"
            );
        }
    }

    #[test]
    fn hosts_name_their_arch_differently() {
        let mut arm = debian("trixie", "13", "default");
        arm["arch"] = "armhf".into();
        let catalog = catalog(&[arm]);
        // Rust, and so the agent, calls a 32-bit ARM host `arm`.
        for arch in ["armv7l", "arm"] {
            assert_eq!(catalog.for_arch(arch).len(), 1, "{arch}");
        }
        for arch in ["x86_64", "armhf", ""] {
            assert!(catalog.for_arch(arch).is_empty(), "{arch}");
        }
    }
}
