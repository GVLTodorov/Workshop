//! `/healthz` and `/metrics` (reqs.md, Section 6).

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::error;

use crate::metrics::Metrics;

/// Whether the polling loop is still running. A failed poll still counts as running.
pub struct Health {
    last_beat: Mutex<Instant>,
    max_age: Duration,
}

impl Health {
    pub fn new(poll_interval: Duration, router_timeout: Duration) -> Self {
        Self {
            last_beat: Mutex::new(Instant::now()),
            // Leaves room for a poll in which every router and Telegram request times out. One poll
            // makes four router requests: connect, log in, and read two tables.
            max_age: poll_interval
                .saturating_mul(3)
                .saturating_add(router_timeout.saturating_mul(4))
                .saturating_add(Duration::from_secs(120)),
        }
    }

    /// Called by the polling loop on every round.
    pub fn beat(&self) {
        *self
            .last_beat
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    fn is_alive(&self) -> bool {
        let last_beat = *self
            .last_beat
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        last_beat.elapsed() <= self.max_age
    }
}

pub async fn serve(
    listener: TcpListener,
    metrics: Arc<Metrics>,
    health: Arc<Health>,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let app = Router::new()
        .route("/healthz", get(healthz).with_state(health))
        .route("/metrics", get(render_metrics).with_state(metrics));

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

async fn healthz(State(health): State<Arc<Health>>) -> Response {
    let (status, body) = if health.is_alive() {
        (StatusCode::OK, r#"{"status":"ok"}"#)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"stalled"}"#)
    };
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

async fn render_metrics(State(metrics): State<Arc<Metrics>>) -> Response {
    const FORMAT: &str = "application/openmetrics-text; version=1.0.0; charset=utf-8";
    match metrics.render() {
        Ok(body) => ([(header::CONTENT_TYPE, FORMAT)], body).into_response(),
        Err(error) => {
            error!(%error, "could not render metrics");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_expires_without_a_beat() {
        let health = Health {
            last_beat: Mutex::new(Instant::now()),
            max_age: Duration::ZERO,
        };
        std::thread::sleep(Duration::from_millis(5));
        assert!(!health.is_alive());
        assert!(Health::new(Duration::from_secs(10), Duration::from_secs(10)).is_alive());
    }
}
