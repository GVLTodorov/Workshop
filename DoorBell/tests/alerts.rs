//! The whole service, from the router's tables to the Telegram chat.
#![allow(clippy::unwrap_used)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use doorbell::http::Health;
use doorbell::message;
use doorbell::metrics::Metrics;
use doorbell::monitor::Monitor;
use doorbell::status::Status;
use doorbell::storage::Storage;
use doorbell::telegram::{Client, TelegramError};

use support::telegram::{Answer, FakeTelegram, TOKEN};
use support::{FakeRouter, Fault, Row};

const SUMMARY: &str = "🔔 <b>Now watching 2 devices</b>";

fn start_message() -> String {
    message::started(&doorbell::version())
}

fn lease(mac: &'static str, name: &'static str, ip: &'static str) -> Row {
    vec![
        ("status", "bound"),
        ("mac-address", mac),
        ("host-name", name),
        ("address", ip),
    ]
}

fn tv() -> Row {
    lease("00:00:00:00:00:01", "tv", "10.0.0.1")
}

fn laptop() -> Row {
    lease("00:00:00:00:00:02", "laptop", "10.0.0.2")
}

fn phone() -> Row {
    let mut phone = lease("00:00:00:00:00:03", "phone", "10.0.0.3");
    phone.push(("class-id", "android-dhcp-14"));
    phone
}

/// A router, a chat, and a database that outlive any one run of the service.
struct Home {
    router: FakeRouter,
    telegram: FakeTelegram,
    folder: TempDir,
}

struct Service {
    metrics: Arc<Metrics>,
    status: Arc<Status>,
    shutdown: CancellationToken,
    polling: JoinHandle<()>,
}

impl Home {
    /// Starts with the TV and the laptop.
    async fn new() -> Self {
        Self {
            router: FakeRouter::start(vec![tv(), laptop()], vec![]).await,
            telegram: FakeTelegram::start().await,
            folder: tempfile::tempdir().unwrap(),
        }
    }

    fn start(&self) -> Service {
        let mut config = self.router.config(&[]);
        config.poll_interval = Duration::from_millis(20);
        config.telegram.api_url = self.telegram.url.clone();

        let metrics = Arc::new(Metrics::new());
        let health = Arc::new(Health::new(Duration::ZERO, Duration::ZERO));
        let storage = Storage::open(&self.folder.path().join("doorbell.db")).unwrap();
        let status = Arc::new(Status::new(config.poll_interval, config.time_zone.clone()));
        let monitor =
            Monitor::new(&config, storage, metrics.clone(), health, status.clone()).unwrap();
        let shutdown = CancellationToken::new();
        let polling = tokio::spawn(monitor.run(shutdown.clone()));
        Service {
            metrics,
            status,
            shutdown,
            polling,
        }
    }

    /// Starts the service and waits until the first run is over.
    async fn start_settled(&self) -> Service {
        let service = self.start();
        until(|| self.messages() == [SUMMARY]).await;
        service
    }

    fn set_leases(&self, leases: Vec<Row>) {
        self.router.tables.lock().unwrap().leases = leases;
    }

    fn polls(&self) -> u32 {
        self.router.tables.lock().unwrap().polls
    }

    /// Waits long enough for any change so far to have had its full effect.
    async fn settle(&self) {
        let enough = self.polls() + 4;
        until(|| self.polls() >= enough).await;
    }

    /// Every message except the start messages.
    fn messages(&self) -> Vec<String> {
        let mut messages = self.telegram.messages();
        messages.retain(|message| *message != start_message());
        messages
    }

    /// The messages after the first-run summary.
    fn alerts(&self) -> Vec<String> {
        self.messages().split_off(1)
    }

    fn starts(&self) -> usize {
        self.telegram.messages().len() - self.messages().len()
    }
}

impl Service {
    async fn stop(self) {
        self.shutdown.cancel();
        self.polling.await.unwrap();
    }
}

async fn until(condition: impl Fn() -> bool) {
    let wait = async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let limit = Duration::from_secs(10);
    tokio::time::timeout(limit, wait).await.unwrap();
}

#[tokio::test]
async fn every_start_is_announced_once() {
    let home = Home::new().await;
    // It is sent as soon as Telegram works, even while the router doesn't.
    home.router.tables.lock().unwrap().arp = vec![vec![
        ("mac-address", "00:00:00:00:00:01"),
        ("complete", "true"),
    ]];
    home.router.set_fault(Fault::RefuseArp);
    home.telegram.set_answer(Answer::Outage);
    let service = home.start();
    until(|| service.metrics.alert_failures.get() >= 2).await;
    assert_eq!(home.starts(), 0);
    home.telegram.set_answer(Answer::Accept);
    until(|| home.starts() == 1).await;
    until(|| service.metrics.poll_failures.get() >= 10).await;
    service.stop().await;
    assert_eq!(home.telegram.messages(), [start_message()]);

    home.router.set_fault(Fault::None);
    let service = home.start_settled().await;
    home.settle().await;
    service.stop().await;
    // The start message comes before the summary.
    let expected = [start_message(), start_message(), SUMMARY.to_owned()];
    assert_eq!(home.telegram.messages(), expected);
}

#[tokio::test]
async fn the_first_run_sends_one_summary_and_no_alerts() {
    let home = Home::new().await;
    let service = home.start_settled().await;
    home.settle().await;
    assert_eq!(service.metrics.devices_known.get(), 2);
    assert_eq!(service.metrics.new_devices.get(), 0);
    service.stop().await;

    let service = home.start();
    home.settle().await;
    service.stop().await;
    assert_eq!(home.messages(), [SUMMARY]);
}

#[tokio::test]
async fn only_leases_from_the_first_run_count_as_known() {
    fn waiting(mut lease: Row) -> Row {
        lease[0] = ("status", "waiting");
        lease
    }
    fn guest() -> Row {
        lease("00:00:00:00:00:04", "guest", "10.0.0.4")
    }

    let home = Home::new().await;
    home.set_leases(vec![tv(), waiting(phone())]);
    // The summary counts both, but only one is present.
    let service = home.start_settled().await;
    assert_eq!(service.metrics.devices_known.get(), 2);
    assert_eq!(service.metrics.devices_present.get(), 1);

    // The phone returns. The guest has a lease that wasn't there before, but isn't connected.
    home.set_leases(vec![tv(), phone(), waiting(guest())]);
    home.settle().await;
    assert_eq!(service.metrics.devices_present.get(), 2);
    assert_eq!(home.alerts().len(), 0);

    home.set_leases(vec![tv(), phone(), guest()]);
    until(|| home.alerts().len() == 1).await;
    assert!(home.alerts()[0].contains("guest"));
    service.stop().await;
}

#[tokio::test]
async fn a_new_device_alerts_exactly_once() {
    let home = Home::new().await;
    let service = home.start_settled().await;

    home.set_leases(vec![tv(), laptop(), phone()]);
    until(|| home.alerts().len() == 1).await;
    assert!(home.alerts()[0].contains("<code>phone</code>"));
    assert!(home.alerts()[0].contains("<code>00:00:00:00:00:03</code>"));
    assert!(home.alerts()[0].contains("probably a phone (Android)"));

    // It leaves, and comes back with another name and address.
    home.set_leases(vec![tv(), laptop()]);
    home.settle().await;
    let renamed = lease("00:00:00:00:00:03", "renamed", "10.0.0.33");
    home.set_leases(vec![tv(), laptop(), renamed]);
    home.settle().await;
    assert_eq!(service.metrics.new_devices.get(), 1);
    service.stop().await;

    let service = home.start();
    home.settle().await;
    service.stop().await;
    assert_eq!(home.alerts().len(), 1);
}

#[tokio::test]
async fn a_failed_poll_changes_nothing() {
    let home = Home::new().await;
    let service = home.start_settled().await;
    let metrics = &service.metrics;
    assert!(metrics.last_success.get() > 0);

    // The phone is in the leases, which are read before the ARP table fails.
    home.router.set_fault(Fault::RefuseArp);
    {
        let mut tables = home.router.tables.lock().unwrap();
        tables.arp = vec![vec![
            ("mac-address", "00:00:00:00:00:04"),
            ("complete", "true"),
        ]];
        tables.leases = vec![phone()];
    }
    until(|| metrics.router_up.get() == 0).await;
    home.settle().await;
    assert!(metrics.poll_failures.get() > 0);
    assert_eq!(metrics.devices_known.get(), 2);
    assert_eq!(metrics.devices_present.get(), 2);
    let output = metrics.render().unwrap();
    assert!(output.contains(r#"{mac="00:00:00:00:00:01",name="tv"} 1"#));
    assert_eq!(home.alerts().len(), 0);

    home.router.set_fault(Fault::None);
    until(|| home.alerts().len() == 2).await;
    assert_eq!(metrics.router_up.get(), 1);
    service.stop().await;
}

#[tokio::test]
async fn the_status_page_gets_the_latest_state() {
    let home = Home::new().await;
    let service = home.start_settled().await;
    home.settle().await;
    let healthy = service.status.latest().unwrap();
    assert!(healthy.last_success.is_some());
    assert_eq!(healthy.poll_error, None);
    assert_eq!(healthy.telegram_error, None);
    assert_eq!(healthy.devices.len(), 2);
    assert_eq!(healthy.present.len(), 2);

    // The laptop leaves, the phone arrives, and Telegram is down.
    home.telegram.set_answer(Answer::Outage);
    home.set_leases(vec![tv(), phone()]);
    home.settle().await;
    let latest = service.status.latest().unwrap();
    assert!(latest.telegram_error.is_some());
    assert_eq!(latest.devices.len(), 3);
    assert_eq!(latest.present.len(), 2);
    assert!(!latest.present.contains("00:00:00:00:00:02"));

    // A failed poll keeps the devices and says why. Telegram's error goes once it works again.
    home.router.tables.lock().unwrap().arp = vec![vec![
        ("mac-address", "00:00:00:00:00:01"),
        ("complete", "true"),
    ]];
    home.router.set_fault(Fault::RefuseArp);
    home.telegram.set_answer(Answer::Accept);
    home.settle().await;
    let failed = service.status.latest().unwrap();
    assert!(failed.poll_error.unwrap().contains("interrupted"));
    assert_eq!(failed.telegram_error, None);
    assert_eq!(failed.devices.len(), 3);
    assert_eq!(failed.present, latest.present);

    home.router.set_fault(Fault::None);
    home.settle().await;
    assert_eq!(service.status.latest().unwrap().poll_error, None);
    service.stop().await;
}

#[tokio::test]
async fn an_undelivered_alert_is_sent_later() {
    for answer in [Answer::Refuse, Answer::Outage] {
        let home = Home::new().await;
        let service = home.start_settled().await;

        home.telegram.set_answer(answer);
        home.set_leases(vec![tv(), laptop(), phone()]);
        until(|| service.metrics.alert_failures.get() >= 2).await;
        assert_eq!(service.metrics.alerts_pending.get(), 1);
        assert_eq!(home.alerts().len(), 0);

        // Delivery doesn't need the router.
        home.router.set_fault(Fault::RefuseArp);
        home.telegram.set_answer(Answer::Accept);
        until(|| service.metrics.alerts_pending.get() == 0).await;
        home.settle().await;
        assert_eq!(home.alerts().len(), 1);
        service.stop().await;
    }
}

#[tokio::test]
async fn a_restart_before_delivery_still_delivers() {
    let home = Home::new().await;
    let service = home.start_settled().await;
    home.telegram.set_answer(Answer::Outage);
    home.set_leases(vec![tv(), laptop(), phone()]);
    until(|| service.metrics.alerts_pending.get() == 1).await;
    service.stop().await;

    // By now the phone is gone, so only the database knows about it.
    home.set_leases(vec![tv(), laptop()]);
    home.telegram.set_answer(Answer::Accept);
    let service = home.start();
    until(|| home.alerts().len() == 1).await;
    home.settle().await;
    service.stop().await;
    assert_eq!(home.alerts().len(), 1);
    assert!(home.alerts()[0].contains("phone"));
}

#[tokio::test]
async fn an_undelivered_summary_is_sent_later() {
    let home = Home::new().await;
    home.telegram.set_answer(Answer::Outage);
    let service = home.start();
    until(|| service.metrics.alert_failures.get() >= 1).await;
    service.stop().await;

    // The phone arrives before the summary does. It is new, not one of the first devices.
    home.set_leases(vec![tv(), laptop(), phone()]);
    home.telegram.set_answer(Answer::Accept);
    let service = home.start();
    until(|| home.messages().len() == 2).await;
    service.stop().await;
    assert_eq!(home.messages()[0], SUMMARY);
    assert!(home.alerts()[0].contains("phone"));
}

#[tokio::test]
async fn a_rate_limit_is_respected() {
    let home = Home::new().await;
    let service = home.start_settled().await;
    let before = home.telegram.attempts();

    home.telegram.set_answer(Answer::RateLimit { seconds: 1 });
    home.set_leases(vec![tv(), laptop(), phone()]);
    until(|| home.telegram.attempts() > before).await;
    let limited = Instant::now();
    home.telegram.set_answer(Answer::Accept);
    until(|| home.alerts().len() == 1).await;
    assert!(limited.elapsed() >= Duration::from_millis(900));
    assert_eq!(home.telegram.attempts(), before + 2);
    service.stop().await;
}

#[tokio::test]
async fn more_than_five_new_devices_share_a_message() {
    const NEW: [&str; 6] = [
        "00:00:00:00:01:01",
        "00:00:00:00:01:02",
        "00:00:00:00:01:03",
        "00:00:00:00:01:04",
        "00:00:00:00:01:05",
        "00:00:00:00:01:06",
    ];
    for (count, messages) in [(5, 5), (6, 1)] {
        let home = Home::new().await;
        let service = home.start_settled().await;
        home.set_leases(
            NEW[..count]
                .iter()
                .map(|mac| lease(mac, "new", ""))
                .collect(),
        );
        until(|| home.alerts().len() >= messages).await;
        home.settle().await;
        service.stop().await;

        let alerts = home.alerts();
        assert_eq!(alerts.len(), messages);
        for mac in &NEW[..count] {
            assert_eq!(alerts.concat().matches(mac).count(), 1);
        }
    }
}

#[tokio::test]
async fn errors_never_show_the_token() {
    let home = Home::new().await;
    let mut config = home.router.config(&[]).telegram;
    let assert_hidden = |error: TelegramError| {
        let output = format!("{error} {error:?}");
        assert!(!output.contains(TOKEN), "{output}");
    };

    config.api_url = home.telegram.url.clone();
    home.telegram.set_answer(Answer::Refuse);
    let error = Client::new(&config).unwrap().send_message("hi").await;
    assert_hidden(error.unwrap_err());

    // A server that hangs up.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    config.api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { while listener.accept().await.is_ok() {} });
    let error = Client::new(&config).unwrap().send_message("hi").await;
    assert_hidden(error.unwrap_err());

    config.api_url = "not a url".to_owned();
    let error = Client::new(&config).unwrap().send_message("hi").await;
    assert_hidden(error.unwrap_err());
}
