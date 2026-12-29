//! What the polling loop tells the status page.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::storage::KnownDevice;

/// The result of the latest round of the polling loop.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// UTC, in seconds since the Unix epoch. `None` until a poll succeeds after the start.
    pub last_success: Option<i64>,
    /// Why the latest poll failed.
    pub poll_error: Option<String>,
    /// Why the latest message wasn't sent.
    pub telegram_error: Option<String>,
    /// The MAC addresses seen in the last successful poll.
    pub present: HashSet<String>,
    pub devices: Vec<KnownDevice>,
}

/// Shared by the polling loop, which writes it, and the status page, which reads it.
pub struct Status {
    /// UTC, in seconds since the Unix epoch.
    pub started_at: i64,
    pub poll_interval: Duration,
    pub time_zone: TimeZone,
    /// `None` until the first round is over.
    latest: Mutex<Option<Snapshot>>,
}

impl Status {
    pub fn new(poll_interval: Duration, time_zone: TimeZone) -> Self {
        Self {
            started_at: Timestamp::now().as_second(),
            poll_interval,
            time_zone,
            latest: Mutex::new(None),
        }
    }

    pub fn publish(&self, snapshot: Snapshot) {
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(snapshot);
    }

    pub fn latest(&self) -> Option<Snapshot> {
        self.latest
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}
