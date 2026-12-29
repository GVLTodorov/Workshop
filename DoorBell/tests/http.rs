#![allow(clippy::unwrap_used)]

use std::sync::Arc;
use std::time::Duration;

use jiff::tz::TimeZone;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use doorbell::healthcheck;
use doorbell::http::{Health, serve};
use doorbell::metrics::Metrics;
use doorbell::status::Status;

async fn get(port: u16, path: &str) -> String {
    get_accepting(port, path, "*/*").await
}

async fn get_accepting(port: u16, path: &str, accept: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: localhost\r\nAccept: {accept}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

#[tokio::test]
async fn serves_every_page_until_shutdown() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let metrics = Arc::new(Metrics::new());
    let health = Arc::new(Health::new(
        Duration::from_secs(60),
        Duration::from_secs(10),
    ));
    let shutdown = CancellationToken::new();
    let status = Arc::new(Status::new(Duration::from_secs(60), TimeZone::UTC));
    let server = serve(listener, metrics.clone(), health, status, shutdown.clone());
    let server = tokio::spawn(server);

    let response = get(port, "/").await;
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.contains("content-type: text/html;"));
    assert!(response.contains("content-security-policy: default-src 'none';"));
    assert!(response.contains("Starting"));
    let response = get(port, "/icon.svg").await;
    assert!(response.contains("content-type: image/svg+xml"));
    assert!(response.contains("<svg"));

    let response = get(port, "/healthz").await;
    assert!(response.starts_with("HTTP/1.1 200"));
    assert!(response.ends_with(r#"{"status":"ok"}"#));
    tokio::task::spawn_blocking(move || healthcheck::check(port))
        .await
        .unwrap()
        .unwrap();

    metrics.poll_failures.inc();
    metrics
        .device_present
        .get_or_create(&vec![
            ("mac".to_owned(), "AA:BB:CC:DD:EE:FF".to_owned()),
            ("name".to_owned(), "phone".to_owned()),
        ])
        .set(1);
    let response = get(port, "/metrics").await;
    for line in [
        "doorbell_router_up 0",
        "doorbell_last_success_timestamp_seconds 0",
        "doorbell_poll_failures_total 1",
        "doorbell_devices_known 0",
        "doorbell_devices_present 0",
        "doorbell_new_devices_total 0",
        "doorbell_alerts_pending 0",
        "doorbell_alert_failures_total 0",
        r#"doorbell_device_present{mac="AA:BB:CC:DD:EE:FF",name="phone"} 1"#,
    ] {
        assert!(response.lines().any(|l| l == line), "missing: {line}");
    }

    let browser = "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8";
    let prometheus =
        "application/openmetrics-text;version=1.0.0;q=0.6,text/plain;version=0.0.4;q=0.5";
    for (accept, content_type) in [
        (browser, "content-type: text/plain;"),
        (prometheus, "content-type: application/openmetrics-text;"),
    ] {
        let response = get_accepting(port, "/metrics", accept).await;
        assert!(response.contains(content_type), "{accept}: {response}");
    }

    shutdown.cancel();
    server.await.unwrap().unwrap();
}
