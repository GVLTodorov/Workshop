//! The SQLite database (reqs.md, Section 5).

use std::path::Path;

use rusqlite::types::{Assign, FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{Connection, OptionalExtension, ToSql, params};
use thiserror::Error;

use crate::router::{Device, Devices, Source, UNKNOWN_NAME};

/// Applied in order. SQLite's `user_version` holds how many have run, so never edit or reorder an
/// entry after it has been released: add a new one.
const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_initial.sql"),
    include_str!("../migrations/002_class_id.sql"),
];

/// The key in the `state` table that exists once the first run has saved its devices.
const FIRST_RUN: &str = "first_run";
const SUMMARY_PENDING: &str = "summary_pending";
const SUMMARY_SENT: &str = "summary_sent";

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("could not create the database folder: {0}")]
    Folder(#[from] std::io::Error),
    #[error("the database was written by a newer version of DoorBell (schema {0})")]
    TooNew(usize),
}

/// A new device that Telegram hasn't accepted a message about yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alert {
    pub mac: String,
    pub name: String,
    pub ip: Option<String>,
    pub source: Source,
    pub class_id: Option<String>,
    /// UTC, in seconds since the Unix epoch.
    pub first_seen: i64,
}

/// Any device in the database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownDevice {
    pub mac: String,
    pub name: String,
    pub ip: Option<String>,
    pub class_id: Option<String>,
    /// UTC, in seconds since the Unix epoch, like `last_seen`.
    pub first_seen: i64,
    pub last_seen: i64,
    /// Known since the first run, so there was never an alert about it.
    pub baseline: bool,
}

pub struct Storage {
    connection: Connection,
}

impl Storage {
    /// Opens or creates the database and brings its schema up to date.
    pub fn open(path: &Path) -> Result<Self, StorageError> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let mut connection = Connection::open(path)?;
        migrate(&mut connection)?;
        Ok(Self { connection })
    }

    /// Saves the devices of a successful poll, all or none, and returns the new ones.
    ///
    /// On the first run every device counts as known, so none are new. That includes the offline
    /// ones, which would otherwise alert one by one as they return. Later runs ignore those.
    pub fn record_poll<'a>(
        &mut self,
        devices: &'a Devices,
        now: i64,
    ) -> Result<Vec<&'a Device>, StorageError> {
        let transaction = self.connection.transaction()?;
        let first_run = transaction.execute(
            "INSERT INTO state (key, value) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            [FIRST_RUN, SUMMARY_PENDING],
        )? == 1;
        let (alert_state, offline) = if first_run {
            ("baseline", &devices.offline[..])
        } else {
            ("pending", &[][..])
        };

        let mut added = Vec::new();
        for device in devices.present.iter().chain(offline) {
            let is_new = transaction.execute(
                "INSERT INTO devices
                     (mac, name, ip, source, first_seen, last_seen, alert_state, class_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7) ON CONFLICT DO NOTHING",
                params![
                    device.mac,
                    device.name,
                    device.ip,
                    device.source,
                    now,
                    alert_state,
                    device.class_id
                ],
            )? == 1;
            if is_new {
                added.push(device);
            } else {
                // A missing value doesn't replace a known one: a device whose lease has ended can
                // still be in the ARP table, which has no name for it.
                transaction.execute(
                    "UPDATE devices
                     SET name = CASE ?2 WHEN ?5 THEN name ELSE ?2 END,
                         ip = coalesce(?3, ip),
                         last_seen = ?4,
                         class_id = coalesce(?6, class_id)
                     WHERE mac = ?1",
                    params![
                        device.mac,
                        device.name,
                        device.ip,
                        now,
                        UNKNOWN_NAME,
                        device.class_id
                    ],
                )?;
            }
        }
        transaction.commit()?;
        Ok(if first_run { Vec::new() } else { added })
    }

    /// The number of devices for the first-run summary, or `None` if it isn't waiting to be sent.
    pub fn pending_summary(&self) -> Result<Option<i64>, StorageError> {
        let state: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM state WHERE key = ?1",
                [FIRST_RUN],
                |row| row.get(0),
            )
            .optional()?;
        if state.as_deref() != Some(SUMMARY_PENDING) {
            return Ok(None);
        }
        self.count("SELECT count(*) FROM devices WHERE alert_state = 'baseline'")
            .map(Some)
    }

    pub fn mark_summary_sent(&mut self) -> Result<(), StorageError> {
        self.connection.execute(
            "UPDATE state SET value = ?2 WHERE key = ?1",
            [FIRST_RUN, SUMMARY_SENT],
        )?;
        Ok(())
    }

    /// Oldest first.
    pub fn pending_alerts(&self) -> Result<Vec<Alert>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT mac, name, ip, source, first_seen, class_id FROM devices
             WHERE alert_state = 'pending' ORDER BY first_seen, mac",
        )?;
        let alerts = statement.query_map([], |row| {
            Ok(Alert {
                mac: row.get(0)?,
                name: row.get(1)?,
                ip: row.get(2)?,
                source: row.get(3)?,
                first_seen: row.get(4)?,
                class_id: row.get(5)?,
            })
        })?;
        Ok(alerts.collect::<Result<_, _>>()?)
    }

    pub fn mark_sent(&mut self, alerts: &[Alert]) -> Result<(), StorageError> {
        let transaction = self.connection.transaction()?;
        for alert in alerts {
            transaction.execute(
                "UPDATE devices SET alert_state = 'sent' WHERE mac = ?1",
                [&alert.mac],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// The most recently seen first.
    pub fn devices(&self) -> Result<Vec<KnownDevice>, StorageError> {
        let mut statement = self.connection.prepare(
            "SELECT mac, name, ip, first_seen, last_seen, alert_state = 'baseline', class_id
             FROM devices
             ORDER BY last_seen DESC, name COLLATE NOCASE, mac",
        )?;
        let devices = statement.query_map([], |row| {
            Ok(KnownDevice {
                mac: row.get(0)?,
                name: row.get(1)?,
                ip: row.get(2)?,
                first_seen: row.get(3)?,
                last_seen: row.get(4)?,
                baseline: row.get(5)?,
                class_id: row.get(6)?,
            })
        })?;
        Ok(devices.collect::<Result<_, _>>()?)
    }

    pub fn device_count(&self) -> Result<i64, StorageError> {
        self.count("SELECT count(*) FROM devices")
    }

    pub fn pending_alert_count(&self) -> Result<i64, StorageError> {
        self.count("SELECT count(*) FROM devices WHERE alert_state = 'pending'")
    }

    fn count(&self, sql: &str) -> Result<i64, StorageError> {
        Ok(self.connection.query_row(sql, [], |row| row.get(0))?)
    }
}

impl ToSql for Source {
    fn to_sql(&self, target: Assign<'_>) -> rusqlite::Result<()> {
        match self {
            Self::Dhcp => "dhcp",
            Self::Arp => "arp",
        }
        .to_sql(target)
    }
}

impl FromSql for Source {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "dhcp" => Ok(Self::Dhcp),
            "arp" => Ok(Self::Arp),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

fn migrate(connection: &mut Connection) -> Result<(), StorageError> {
    let applied: u32 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let applied = applied as usize;
    if applied > MIGRATIONS.len() {
        return Err(StorageError::TooNew(applied));
    }

    for (index, sql) in MIGRATIONS.iter().enumerate().skip(applied) {
        let transaction = connection.transaction()?;
        transaction.execute_batch(sql)?;
        transaction.execute_batch(&format!("PRAGMA user_version = {}", index + 1))?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn present(devices: &[Device]) -> Devices {
        Devices {
            present: devices.to_vec(),
            offline: vec![],
        }
    }

    fn device(mac: &str, name: &str, ip: Option<&str>) -> Device {
        Device {
            mac: mac.to_owned(),
            name: name.to_owned(),
            ip: ip.map(str::to_owned),
            source: Source::Dhcp,
            class_id: None,
        }
    }

    #[test]
    fn follows_a_device_from_new_to_sent_across_reopening() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new/doorbell.db");
        let old = device("AA:BB:CC:DD:EE:01", "tv", None);
        let new = device("AA:BB:CC:DD:EE:02", "phone", Some("10.0.0.2"));

        let mut storage = Storage::open(&path).unwrap();
        assert_eq!(storage.pending_summary().unwrap(), None);
        assert_eq!(
            storage
                .record_poll(&present(std::slice::from_ref(&old)), 1)
                .unwrap(),
            Vec::<&Device>::new()
        );
        assert_eq!(storage.pending_summary().unwrap(), Some(1));
        assert_eq!(storage.pending_alerts().unwrap(), []);

        let mut storage = Storage::open(&path).unwrap();
        assert_eq!(storage.pending_summary().unwrap(), Some(1));
        storage.mark_summary_sent().unwrap();
        assert_eq!(
            storage
                .record_poll(&present(&[old, new.clone()]), 2)
                .unwrap(),
            [&new]
        );

        let mut storage = Storage::open(&path).unwrap();
        assert_eq!(storage.pending_summary().unwrap(), None);
        let alerts = storage.pending_alerts().unwrap();
        let expected = Alert {
            mac: new.mac.clone(),
            name: new.name.clone(),
            ip: new.ip.clone(),
            source: Source::Dhcp,
            class_id: None,
            first_seen: 2,
        };
        assert_eq!(alerts, [expected]);
        storage.mark_sent(&alerts).unwrap();

        let mut storage = Storage::open(&path).unwrap();
        assert!(storage.record_poll(&present(&[new]), 3).unwrap().is_empty());
        assert_eq!(storage.pending_alert_count().unwrap(), 0);
        assert_eq!(storage.device_count().unwrap(), 2);

        let devices = storage.devices().unwrap();
        let summary: Vec<_> = devices
            .iter()
            .map(|d| (d.name.as_str(), d.first_seen, d.last_seen, d.baseline))
            .collect();
        assert_eq!(summary, [("phone", 2, 3, false), ("tv", 1, 2, true)]);
    }

    #[test]
    fn a_missing_name_or_address_keeps_the_known_one() {
        const MAC: &str = "AA:BB:CC:DD:EE:01";
        let folder = tempfile::tempdir().unwrap();
        let mut storage = Storage::open(&folder.path().join("doorbell.db")).unwrap();
        storage.record_poll(&Devices::default(), 1).unwrap();

        for (seen, name, ip) in [
            (device(MAC, "phone", Some("10.0.0.1")), "phone", "10.0.0.1"),
            (device(MAC, UNKNOWN_NAME, None), "phone", "10.0.0.1"),
            (
                device(MAC, "tablet", Some("10.0.0.2")),
                "tablet",
                "10.0.0.2",
            ),
        ] {
            storage.record_poll(&present(&[seen]), 2).unwrap();
            let alert = &storage.pending_alerts().unwrap()[0];
            assert_eq!((alert.name.as_str(), alert.ip.as_deref()), (name, Some(ip)));
        }
    }

    #[test]
    fn a_database_from_the_first_version_is_upgraded() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("doorbell.db");
        let connection = Connection::open(&path).unwrap();
        connection.execute_batch(MIGRATIONS[0]).unwrap();
        connection
            .execute_batch(
                "PRAGMA user_version = 1;
                 INSERT INTO state VALUES ('first_run', 'summary_sent');
                 INSERT INTO devices
                 VALUES ('AA:BB:CC:DD:EE:01', 'phone', NULL, 'dhcp', 1, 1, 'pending');",
            )
            .unwrap();
        drop(connection);

        let mut storage = Storage::open(&path).unwrap();
        assert_eq!(storage.pending_alerts().unwrap()[0].class_id, None);

        // The class is filled in when the device is seen again.
        let mut phone = device("AA:BB:CC:DD:EE:01", "phone", None);
        phone.class_id = Some("android-dhcp-14".to_owned());
        assert!(
            storage
                .record_poll(&present(&[phone]), 2)
                .unwrap()
                .is_empty()
        );
        let alert = &storage.pending_alerts().unwrap()[0];
        assert_eq!(alert.class_id.as_deref(), Some("android-dhcp-14"));
        assert_eq!(storage.devices().unwrap()[0].class_id, alert.class_id);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("doorbell.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch("PRAGMA user_version = 999")
            .unwrap();
        drop(connection);

        assert!(matches!(
            Storage::open(&path),
            Err(StorageError::TooNew(999))
        ));
    }
}
