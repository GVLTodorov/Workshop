//! Prometheus metrics (reqs.md, Section 6).

use std::fmt;

use prometheus_client::encoding::text::encode;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;
use prometheus_client::registry::Registry;

/// `mac` and `name`, as label pairs.
pub type DeviceLabels = Vec<(String, String)>;

#[derive(Default)]
pub struct Metrics {
    registry: Registry,
    pub router_up: Gauge,
    pub last_success: Gauge,
    pub poll_failures: Counter,
    pub devices_known: Gauge,
    pub devices_present: Gauge,
    pub new_devices: Counter,
    pub alerts_pending: Gauge,
    pub alert_failures: Counter,
    pub device_present: Family<DeviceLabels, Gauge>,
}

impl Metrics {
    pub fn new() -> Self {
        let mut metrics = Self::default();
        let registry = &mut metrics.registry;

        let gauges = [
            (
                "doorbell_router_up",
                "1 if the last poll succeeded",
                &metrics.router_up,
            ),
            (
                "doorbell_last_success_timestamp_seconds",
                "Time of the last successful poll",
                &metrics.last_success,
            ),
            (
                "doorbell_devices_known",
                "Devices in the database",
                &metrics.devices_known,
            ),
            (
                "doorbell_devices_present",
                "Devices seen in the last successful poll",
                &metrics.devices_present,
            ),
            (
                "doorbell_alerts_pending",
                "Alerts not delivered yet",
                &metrics.alerts_pending,
            ),
        ];
        for (name, help, gauge) in gauges {
            registry.register(name, help, gauge.clone());
        }

        // The encoder adds the `_total` suffix.
        let counters = [
            (
                "doorbell_poll_failures",
                "Failed polls",
                &metrics.poll_failures,
            ),
            (
                "doorbell_new_devices",
                "New devices found",
                &metrics.new_devices,
            ),
            (
                "doorbell_alert_failures",
                "Failed Telegram requests",
                &metrics.alert_failures,
            ),
        ];
        for (name, help, counter) in counters {
            registry.register(name, help, counter.clone());
        }

        registry.register(
            "doorbell_device_present",
            "1 for each device present now",
            metrics.device_present.clone(),
        );
        metrics
    }

    pub fn render(&self) -> Result<String, fmt::Error> {
        let mut output = String::new();
        encode(&mut output, &self.registry)?;
        Ok(output)
    }
}
