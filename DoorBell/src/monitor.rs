//! The polling loop: reads the router, saves the devices, and sends the alerts.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use thiserror::Error;
use tokio::time::{MissedTickBehavior, interval};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::config::Config;
use crate::http::Health;
use crate::kind;
use crate::message;
use crate::metrics::Metrics;
use crate::router::{Device, Router};
use crate::routeros::RouterError;
use crate::status::{Snapshot, Status};
use crate::storage::{Storage, StorageError};
use crate::telegram::{self, TelegramError};

/// With more alerts than this, they are combined instead of sent one by one.
const MAX_SEPARATE_ALERTS: usize = 5;

/// A limit on `retry_after`, so that a wrong value can't silence the service for good.
const MAX_PAUSE: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Error)]
enum PollError {
    #[error(transparent)]
    Router(#[from] RouterError),
    #[error(transparent)]
    Storage(#[from] StorageError),
}

enum Delivery {
    Accepted,
    /// Telegram refused this message, but may accept another.
    Refused,
    /// Telegram can't be used now, so sending more is pointless.
    Unavailable,
}

pub struct Monitor {
    poll_interval: Duration,
    time_zone: TimeZone,
    router: Router,
    telegram: telegram::Client,
    /// Whether the start message was accepted. Not saved, because every start has its own.
    start_announced: bool,
    /// Set while Telegram's rate limit applies.
    paused_until: Option<Instant>,
    storage: Storage,
    metrics: Arc<Metrics>,
    health: Arc<Health>,
    status: Arc<Status>,
    /// Published to `status` at the end of every round.
    snapshot: Snapshot,
}

impl Monitor {
    pub fn new(
        config: &Config,
        storage: Storage,
        metrics: Arc<Metrics>,
        health: Arc<Health>,
        status: Arc<Status>,
    ) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            poll_interval: config.poll_interval,
            time_zone: config.time_zone.clone(),
            router: Router::new(&config.router)?,
            telegram: telegram::Client::new(&config.telegram)?,
            start_announced: false,
            paused_until: None,
            storage,
            metrics,
            health,
            status,
            snapshot: Snapshot::default(),
        })
    }

    /// Polls until `shutdown` is cancelled. Errors are logged and counted, never returned.
    pub async fn run(mut self, shutdown: CancellationToken) {
        let mut ticks = interval(self.poll_interval);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                _ = ticks.tick() => {}
            }
            self.health.beat();
            // Stopping in the middle is safe. An alert is saved before it is sent, so at worst it
            // is sent again after the restart.
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = self.round() => {}
            }
        }
    }

    async fn round(&mut self) {
        if let Err(error) = self.poll().await {
            self.metrics.router_up.set(0);
            self.metrics.poll_failures.inc();
            warn!(%error, "poll failed");
            self.snapshot.poll_error = Some(error.to_string());
        } else {
            self.snapshot.poll_error = None;
        }
        // Also after a failed poll, because older alerts can be waiting.
        if let Err(error) = self.deliver().await {
            warn!(%error, "could not read or update the alerts");
        }
        if let Err(error) = self.update_stored_counts() {
            warn!(%error, "could not count the devices");
        }
        match self.storage.devices() {
            Ok(devices) => self.snapshot.devices = devices,
            Err(error) => warn!(%error, "could not list the devices"),
        }
        self.status.publish(self.snapshot.clone());
    }

    /// Reads the router and saves the result. Any error leaves the database and the device metrics
    /// as they were.
    async fn poll(&mut self) -> Result<(), PollError> {
        let devices = self.router.fetch_devices().await?;
        let now = Timestamp::now().as_second();
        let new = self.storage.record_poll(&devices, now)?;

        debug!(count = devices.present.len(), "poll succeeded");
        for device in new {
            let kind = kind::guess(&device.name, device.class_id.as_deref())
                .map_or("unknown".to_owned(), |guess| guess.to_string());
            // Fields given as text are logged quoted and escaped, so a device's name can't add lines
            // to the log.
            info!(
                name = device.name.as_str(),
                ip = device.ip.as_deref().unwrap_or("unknown"),
                mac = device.mac.as_str(),
                r#type = kind,
                "new device found"
            );
            self.metrics.new_devices.inc();
        }
        self.metrics.router_up.set(1);
        self.metrics.last_success.set(now);
        self.record_present(&devices.present);
        self.snapshot.last_success = Some(now);
        self.snapshot.present = devices.present.into_iter().map(|d| d.mac).collect();
        Ok(())
    }

    /// Sends everything that is waiting. Whatever fails is tried again in a later round.
    async fn deliver(&mut self) -> Result<(), StorageError> {
        if self
            .paused_until
            .is_some_and(|until| Instant::now() < until)
        {
            return Ok(());
        }
        // Whatever failed before is tried again now, and sets this again if it still fails.
        self.snapshot.telegram_error = None;

        if !self.start_announced {
            match self.send(&message::started(&crate::version())).await {
                Delivery::Accepted => self.start_announced = true,
                Delivery::Refused => {}
                Delivery::Unavailable => return Ok(()),
            }
        }

        if let Some(devices) = self.storage.pending_summary()? {
            match self.send(&message::summary(devices)).await {
                Delivery::Accepted => self.storage.mark_summary_sent()?,
                Delivery::Refused => {}
                Delivery::Unavailable => return Ok(()),
            }
        }

        let alerts = self.storage.pending_alerts()?;
        let per_message = if alerts.len() > MAX_SEPARATE_ALERTS {
            message::MAX_DEVICES
        } else {
            1
        };
        for alerts in alerts.chunks(per_message) {
            let text = match alerts {
                [alert] => message::new_device(alert, &self.time_zone),
                _ => message::new_devices(alerts, &self.time_zone),
            };
            match self.send(&text).await {
                Delivery::Accepted => self.storage.mark_sent(alerts)?,
                Delivery::Refused => {}
                Delivery::Unavailable => return Ok(()),
            }
        }
        Ok(())
    }

    async fn send(&mut self, text: &str) -> Delivery {
        let Err(error) = self.telegram.send_message(text).await else {
            info!("message sent");
            return Delivery::Accepted;
        };
        self.metrics.alert_failures.inc();
        warn!(%error, "message not sent, will try again");
        self.snapshot.telegram_error = Some(error.to_string());
        match error {
            TelegramError::Refused { .. } => Delivery::Refused,
            TelegramError::Request(_) => Delivery::Unavailable,
            TelegramError::RateLimited(pause) => {
                self.paused_until = Some(Instant::now() + pause.min(MAX_PAUSE));
                Delivery::Unavailable
            }
        }
    }

    fn record_present(&self, devices: &[Device]) {
        self.metrics
            .devices_present
            .set(i64::try_from(devices.len()).unwrap_or(i64::MAX));

        // Cleared first so that a device that left, or changed its name, has no old series.
        self.metrics.device_present.clear();
        for device in devices {
            let labels = vec![
                ("mac".to_owned(), device.mac.clone()),
                ("name".to_owned(), device.name.clone()),
            ];
            self.metrics.device_present.get_or_create(&labels).set(1);
        }
    }

    fn update_stored_counts(&self) -> Result<(), StorageError> {
        self.metrics.devices_known.set(self.storage.device_count()?);
        self.metrics
            .alerts_pending
            .set(self.storage.pending_alert_count()?);
        Ok(())
    }
}
