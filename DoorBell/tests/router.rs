#![allow(clippy::unwrap_used)]

mod support;

use doorbell::config::Config;
use doorbell::router::{Device, Router, Source};
use doorbell::routeros::RouterError;

use support::{FakeRouter, Fault, PASSWORD, Row};

fn leases() -> Vec<Row> {
    vec![vec![
        ("status", "bound"),
        ("mac-address", "AA:BB:CC:DD:EE:01"),
        ("address", "10.0.0.1"),
        ("server", "lan"),
        ("host-name", "phone"),
        ("class-id", "android-dhcp-14"),
    ]]
}

fn arp() -> Vec<Row> {
    vec![
        vec![
            ("mac-address", "AA:BB:CC:DD:EE:01"),
            ("address", "10.0.0.1"),
            ("interface", "bridge"),
            ("complete", "true"),
        ],
        vec![
            ("mac-address", "AA:BB:CC:DD:EE:02"),
            ("address", "10.0.0.2"),
            ("interface", "bridge"),
            ("complete", "true"),
            ("comment", "printer"),
        ],
    ]
}

fn expected_devices() -> [Device; 2] {
    [
        Device {
            mac: "AA:BB:CC:DD:EE:01".to_owned(),
            name: "phone".to_owned(),
            ip: Some("10.0.0.1".to_owned()),
            source: Source::Dhcp,
            class_id: Some("android-dhcp-14".to_owned()),
        },
        Device {
            mac: "AA:BB:CC:DD:EE:02".to_owned(),
            name: "printer".to_owned(),
            ip: Some("10.0.0.2".to_owned()),
            source: Source::Arp,
            class_id: None,
        },
    ]
}

async fn fetch(config: &Config) -> Result<Vec<Device>, RouterError> {
    let devices = Router::new(&config.router).unwrap().fetch_devices().await;
    devices.map(|devices| devices.present)
}

#[tokio::test]
async fn reads_devices_from_both_tables() {
    let fake = FakeRouter::start(leases(), arp()).await;
    assert_eq!(fetch(&fake.config(&[])).await.unwrap(), expected_devices());
}

#[tokio::test]
async fn empty_tables_are_a_success() {
    let fake = FakeRouter::start(vec![], vec![]).await;
    assert_eq!(fetch(&fake.config(&[])).await.unwrap(), []);
}

#[tokio::test]
async fn reads_values_longer_than_a_one_byte_length() {
    const LONG: &str = concat!(
        "a comment that is longer than 127 bytes, so that its length needs two bytes on the wire, ",
        "which is easy to get wrong and hard to notice with short names"
    );
    let mut leases = leases();
    leases[0].push(("comment", LONG));
    let fake = FakeRouter::start(leases, vec![]).await;
    assert_eq!(fetch(&fake.config(&[])).await.unwrap()[0].name, LONG);
}

#[tokio::test]
async fn a_wrong_password_is_reported_without_showing_it() {
    let fake = FakeRouter::start(leases(), arp()).await;
    let config = fake.config(&[("MIKROTIK_PASSWORD", "wrong-secret")]);
    let error = fetch(&config).await.unwrap_err();
    assert!(matches!(&error, RouterError::Refused { command, .. } if command == "/login"));
    let output = format!("{error} {error:?}");
    assert!(output.contains("invalid user name or password"));
    assert!(!output.contains("wrong-secret") && !output.contains(PASSWORD));
}

#[tokio::test]
async fn a_partial_answer_is_an_error() {
    let fake = FakeRouter::start(leases(), arp()).await;
    let config = fake.config(&[]);

    fake.set_fault(Fault::RefuseArp);
    let error = fetch(&config).await.unwrap_err();
    assert!(matches!(error, RouterError::Refused { .. }), "{error:?}");

    fake.set_fault(Fault::CloseDuringArp);
    let error = fetch(&config).await.unwrap_err();
    assert!(matches!(error, RouterError::Io(_)), "{error:?}");
}

#[tokio::test]
async fn a_silent_router_times_out() {
    let fake = FakeRouter::start(leases(), arp()).await;
    fake.set_fault(Fault::Hang);
    let error = fetch(&fake.config(&[("MIKROTIK_TIMEOUT", "200ms")]))
        .await
        .unwrap_err();
    assert!(matches!(error, RouterError::Timeout(_)), "{error:?}");
}

#[tokio::test]
async fn tls_needs_a_trusted_certificate_unless_told_otherwise() {
    let fake = FakeRouter::start_tls(leases(), arp()).await;
    let tls = ("MIKROTIK_USE_TLS", "true");

    let error = fetch(&fake.config(&[tls])).await.unwrap_err();
    assert!(error.to_string().contains("certificate"), "{error}");

    let config = fake.config(&[tls, ("MIKROTIK_INSECURE_SKIP_VERIFY", "true")]);
    assert_eq!(fetch(&config).await.unwrap(), expected_devices());
}
