//! The status page, `/healthz`, and `/metrics` (reqs.md, Section 6).

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use jiff::Timestamp;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::error;

use crate::metrics::Metrics;
use crate::page;
use crate::status::Status;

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
    status: Arc<Status>,
    shutdown: CancellationToken,
) -> io::Result<()> {
    let page = PageState {
        metrics: metrics.clone(),
        health: health.clone(),
        status,
    };
    let app = Router::new()
        .route("/", get(status_page).with_state(page))
        .route("/icon.svg", get(icon))
        .route("/healthz", get(healthz).with_state(health))
        .route("/metrics", get(render_metrics).with_state(metrics));

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown.cancelled_owned())
        .await
}

#[derive(Clone)]
struct PageState {
    metrics: Arc<Metrics>,
    health: Arc<Health>,
    status: Arc<Status>,
}

async fn status_page(State(state): State<PageState>) -> Response {
    // Device names are escaped. This is a second barrier: no script can run, whatever a name has.
    const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; img-src 'self'; \
                          base-uri 'none'; form-action 'none'";
    let body = page::render(
        &state.status,
        &state.metrics,
        state.health.is_alive(),
        Timestamp::now().as_second(),
    );
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, body).into_response()
}

async fn icon() -> Response {
    let headers = [
        (header::CONTENT_TYPE, "image/svg+xml"),
        (header::CACHE_CONTROL, "max-age=86400"),
    ];
    (headers, include_str!("../icon.svg")).into_response()
}

async fn healthz(State(health): State<Arc<Health>>) -> Response {
    let (status, body) = if health.is_alive() {
        (StatusCode::OK, r#"{"status":"ok"}"#)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, r#"{"status":"stalled"}"#)
    };
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Prometheus asks for OpenMetrics by name. Browsers don't know that type and would download the page
/// instead of showing it, so everyone else gets the same content as plain text.
async fn render_metrics(State(metrics): State<Arc<Metrics>>, headers: HeaderMap) -> Response {
    const OPENMETRICS: &str = "application/openmetrics-text";
    let wants_openmetrics = headers
        .get_all(header::ACCEPT)
        .iter()
        .any(|value| value.to_str().is_ok_and(|v| v.contains(OPENMETRICS)));
    let format = if wants_openmetrics {
        "application/openmetrics-text; version=1.0.0; charset=utf-8"
    } else {
        "text/plain; version=0.0.4; charset=utf-8"
    };
    match metrics.render() {
        Ok(body) => ([(header::CONTENT_TYPE, format)], body).into_response(),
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
