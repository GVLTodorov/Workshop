//! Finds the devices the MikroTik router can see (reqs.md, Section 3).

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use tracing::warn;

use crate::config::RouterConfig;
use crate::routeros::{Client, Record, RouterError};

/// The name of a device that has none.
pub const UNKNOWN_NAME: &str = "unknown";

const LEASE_PATH: &str = "/ip/dhcp-server/lease";
const LEASE_FIELDS: &[&str] = &[
    "status",
    "active-mac-address",
    "mac-address",
    "active-address",
    "address",
    "active-server",
    "server",
    "comment",
    "host-name",
    "class-id",
];

const ARP_PATH: &str = "/ip/arp";
const ARP_FIELDS: &[&str] = &[
    "mac-address",
    "address",
    "interface",
    "comment",
    "complete",
    "disabled",
    "invalid",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Dhcp,
    Arp,
}

/// A device the router knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Upper case, separated by colons.
    pub mac: String,
    /// Chosen by the device itself in most cases, so don't trust its content or length.
    pub name: String,
    pub ip: Option<String>,
    pub source: Source,
    /// What the device calls its DHCP client. As untrusted as the name.
    pub class_id: Option<String>,
}

/// Both lists are ordered by MAC address and have no device in common.
#[derive(Debug, Default)]
pub struct Devices {
    pub present: Vec<Device>,
    /// Devices that have a lease but aren't connected now. Only the first run uses them.
    pub offline: Vec<Device>,
}

pub struct Router {
    client: Client,
    interfaces: Vec<String>,
    dhcp_servers: Vec<String>,
}

impl Router {
    pub fn new(config: &RouterConfig) -> Result<Self, RouterError> {
        Ok(Self {
            client: Client::new(config)?,
            interfaces: config.interfaces.clone(),
            dhcp_servers: config.dhcp_servers.clone(),
        })
    }

    /// If either table can't be read completely, this is an error and never a shorter list.
    pub async fn fetch_devices(&self) -> Result<Devices, RouterError> {
        let mut session = self.client.connect().await?;
        let leases = session.print(LEASE_PATH, LEASE_FIELDS).await?;
        let arp = session.print(ARP_PATH, ARP_FIELDS).await?;
        Ok(self.merge(&leases, &arp))
    }

    fn merge(&self, leases: &[Record], arp: &[Record]) -> Devices {
        let mut present = BTreeMap::new();
        // Leases go first because their names win.
        let bound = leases.iter().filter(|lease| is(lease, "status", "bound"));
        self.add_leases(&mut present, bound);
        for entry in arp {
            if is(entry, "complete", "true")
                && !is(entry, "disabled", "true")
                && !is(entry, "invalid", "true")
                && allowed(&self.interfaces, value(entry, &["interface"]))
            {
                add(
                    &mut present,
                    value(entry, &["mac-address"]),
                    value(entry, &["comment"]),
                    value(entry, &["address"]),
                    Source::Arp,
                    None,
                );
            }
        }

        // What remains here after the loop has a lease but isn't connected.
        let mut offline = BTreeMap::new();
        self.add_leases(&mut offline, leases);
        for (mac, device) in &mut present {
            // A device with a static address can still have a lease that it doesn't use. That name
            // may be old, so it is the last choice.
            if let Some(leased) = offline.remove(mac)
                && device.name == UNKNOWN_NAME
            {
                device.name = leased.name;
            }
        }
        Devices {
            present: present.into_values().collect(),
            offline: offline.into_values().collect(),
        }
    }

    fn add_leases<'a>(
        &self,
        devices: &mut BTreeMap<String, Device>,
        leases: impl IntoIterator<Item = &'a Record>,
    ) {
        for lease in leases {
            // A static lease can leave out the plain fields or hold a pool name in them, while the
            // `active-` ones describe the actual client.
            if allowed(
                &self.dhcp_servers,
                value(lease, &["active-server", "server"]),
            ) {
                add(
                    devices,
                    value(lease, &["active-mac-address", "mac-address"]),
                    value(lease, &["comment", "host-name"]),
                    value(lease, &["active-address", "address"]),
                    Source::Dhcp,
                    value(lease, &["class-id"]),
                );
            }
        }
    }
}

/// Adds a device, or fills in what an earlier entry with the same MAC address didn't know.
fn add(
    devices: &mut BTreeMap<String, Device>,
    mac: Option<&str>,
    name: Option<&str>,
    ip: Option<&str>,
    source: Source,
    class_id: Option<&str>,
) {
    let Some(mac) = mac else { return };
    let Some(mac) = normalise_mac(mac) else {
        warn!(mac, "ignoring an entry with an invalid MAC address");
        return;
    };

    match devices.entry(mac) {
        Entry::Vacant(entry) => {
            let mac = entry.key().clone();
            entry.insert(Device {
                mac,
                name: name.unwrap_or(UNKNOWN_NAME).to_owned(),
                ip: ip.map(str::to_owned),
                source,
                class_id: class_id.map(str::to_owned),
            });
        }
        Entry::Occupied(mut entry) => {
            let device = entry.get_mut();
            if let (UNKNOWN_NAME, Some(name)) = (device.name.as_str(), name) {
                device.name = name.to_owned();
            }
            if device.ip.is_none() {
                device.ip = ip.map(str::to_owned);
            }
        }
    }
}

/// The first of `fields` that isn't blank.
fn value<'a>(record: &'a Record, fields: &[&str]) -> Option<&'a str> {
    fields
        .iter()
        .filter_map(|field| record.get(*field))
        .map(|value| value.trim())
        .find(|value| !value.is_empty())
}

fn is(record: &Record, field: &str, expected: &str) -> bool {
    record.get(field).is_some_and(|value| value == expected)
}

/// An empty list allows everything.
fn allowed(list: &[String], value: Option<&str>) -> bool {
    list.is_empty() || value.is_some_and(|value| list.iter().any(|item| item == value))
}

/// Returns the address in upper case with colons, or `None` if it isn't a MAC address.
fn normalise_mac(mac: &str) -> Option<String> {
    let parts: Vec<&str> = mac.split([':', '-']).collect();
    let valid = parts.len() == 6
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.bytes().all(|byte| byte.is_ascii_hexdigit()));
    valid.then(|| parts.join(":").to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    const MAC: &str = "AA:BB:CC:DD:EE:01";

    fn router(interfaces: &str, dhcp_servers: &str) -> Router {
        let config = Config::load(|name| {
            Some(
                match name {
                    "INTERFACES" => interfaces,
                    "DHCP_SERVERS" => dhcp_servers,
                    "MIKROTIK_ADDRESS" | "MIKROTIK_USER" | "MIKROTIK_PASSWORD"
                    | "TELEGRAM_BOT_TOKEN" | "TELEGRAM_CHAT_ID" => "x",
                    _ => "",
                }
                .to_owned(),
            )
        });
        Router::new(&config.unwrap().router).unwrap()
    }

    fn record(fields: &[(&str, &str)]) -> Record {
        fields
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn lease(fields: &[(&str, &str)]) -> Record {
        let mut lease = record(&[("status", "bound"), ("mac-address", MAC)]);
        lease.extend(record(fields));
        lease
    }

    fn arp(fields: &[(&str, &str)]) -> Record {
        let mut entry = record(&[("complete", "true"), ("mac-address", MAC)]);
        entry.extend(record(fields));
        entry
    }

    #[test]
    fn merges_both_sources_by_mac() {
        let Devices {
            present: devices, ..
        } = router("", "").merge(
            &[lease(&[
                ("mac-address", "aa:bb:cc:dd:ee:01"),
                ("address", "10.0.0.1"),
            ])],
            &[
                arp(&[("address", "10.0.0.9"), ("comment", "from arp")]),
                arp(&[
                    ("mac-address", "AA-BB-CC-DD-EE-02"),
                    ("address", "10.0.0.2"),
                ]),
            ],
        );
        assert_eq!(
            devices,
            [
                Device {
                    mac: MAC.to_owned(),
                    name: "from arp".to_owned(),
                    ip: Some("10.0.0.1".to_owned()),
                    source: Source::Dhcp,
                    class_id: None,
                },
                Device {
                    mac: "AA:BB:CC:DD:EE:02".to_owned(),
                    name: "unknown".to_owned(),
                    ip: Some("10.0.0.2".to_owned()),
                    source: Source::Arp,
                    class_id: None,
                },
            ]
        );
    }

    #[test]
    fn chooses_the_name_in_order() {
        let comment = ("comment", "lease comment");
        let host = ("host-name", "host");
        let from_arp = arp(&[("comment", "arp comment")]);
        for (fields, expected) in [
            (&[comment, host][..], "lease comment"),
            (&[("comment", "  "), host], "host"),
            (&[], "arp comment"),
        ] {
            let Devices {
                present: devices, ..
            } = router("", "").merge(&[lease(fields)], std::slice::from_ref(&from_arp));
            assert_eq!(devices[0].name, expected);
        }
    }

    #[test]
    fn an_unused_lease_only_gives_a_name_that_is_missing() {
        let unused = lease(&[
            ("status", "waiting"),
            ("address", "10.0.0.50"),
            ("host-name", "server"),
        ]);
        for (comment, expected) in [("", "server"), ("arp comment", "arp comment")] {
            let entry = arp(&[("address", "10.0.0.5"), ("comment", comment)]);
            let devices = router("", "").merge(std::slice::from_ref(&unused), &[entry]);
            let expected = Device {
                mac: MAC.to_owned(),
                name: expected.to_owned(),
                ip: Some("10.0.0.5".to_owned()),
                source: Source::Arp,
                class_id: None,
            };
            assert_eq!(devices.present, [expected]);
            assert_eq!(devices.offline, []);
        }
    }

    #[test]
    fn prefers_what_the_client_is_really_using() {
        let Devices {
            present: devices, ..
        } = router("", "lan").merge(
            &[lease(&[
                ("active-mac-address", "AA:BB:CC:DD:EE:99"),
                ("address", "pool1"),
                ("active-address", "10.0.0.7"),
                ("server", "all"),
                ("active-server", "lan"),
            ])],
            &[],
        );
        assert_eq!(devices[0].mac, "AA:BB:CC:DD:EE:99");
        assert_eq!(devices[0].ip.as_deref(), Some("10.0.0.7"));
    }

    #[test]
    fn skips_entries_that_are_not_present() {
        let Devices {
            present: devices, ..
        } = router("", "").merge(
            &[
                lease(&[("status", "waiting")]),
                lease(&[("status", "offered")]),
                lease(&[("mac-address", "")]),
                lease(&[("mac-address", "not a mac")]),
            ],
            &[
                arp(&[("complete", "false")]),
                arp(&[("disabled", "true")]),
                arp(&[("invalid", "true")]),
                arp(&[("mac-address", "")]),
            ],
        );
        assert_eq!(devices, []);
    }

    #[test]
    fn devices_with_an_unused_lease_are_offline() {
        let waiting = |mac, server| {
            lease(&[
                ("status", "waiting"),
                ("mac-address", mac),
                ("server", server),
                ("comment", "tablet"),
            ])
        };
        let leases = [
            lease(&[("server", "lan")]),
            waiting("AA:BB:CC:DD:EE:02", "lan"),
            waiting("AA:BB:CC:DD:EE:03", "guest"),
            waiting("AA:BB:CC:DD:EE:04", "lan"),
        ];
        // The last one is connected without using its lease.
        let entries = [arp(&[("mac-address", "AA:BB:CC:DD:EE:04")])];

        let router = router("", "lan");
        let Devices { present, offline } = router.merge(&leases, &entries);
        assert_eq!(present.len(), 2);
        assert_eq!(offline.len(), 1);
        assert_eq!(offline[0].mac, "AA:BB:CC:DD:EE:02");
        assert_eq!(offline[0].name, "tablet");
    }

    #[test]
    fn filters_by_interface_and_dhcp_server() {
        let router = router("bridge", "lan");
        let count = |server, interface| {
            let leases = [lease(&[("server", server)])];
            let entries = [arp(&[
                ("mac-address", "AA:BB:CC:DD:EE:02"),
                ("interface", interface),
            ])];
            router.merge(&leases, &entries).present.len()
        };
        assert_eq!(count("lan", "bridge"), 2);
        assert_eq!(count("guest", "bridge"), 1);
        assert_eq!(count("lan", "wan"), 1);
        assert_eq!(count("guest", "wan"), 0);
    }

    #[test]
    fn normalises_mac_addresses() {
        assert_eq!(normalise_mac("aa-bb-cc-dd-ee-01").as_deref(), Some(MAC));
        for invalid in [
            "",
            "AA:BB:CC:DD:EE",
            "AA:BB:CC:DD:EE:0G",
            "AA:BB:CC:DD:EE:001",
        ] {
            assert_eq!(normalise_mac(invalid), None, "{invalid}");
        }
    }
}
