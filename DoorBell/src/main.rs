use std::error::Error;
use std::process::ExitCode;
use std::sync::Arc;

use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::info;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use doorbell::config::{self, Config};
use doorbell::healthcheck;
use doorbell::http::{self, Health};
use doorbell::metrics::Metrics;
use doorbell::monitor::Monitor;
use doorbell::status::Status;
use doorbell::storage::Storage;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => run(),
        ["healthcheck"] => check_health(),
        _ => Err("usage: doorbell [healthcheck]".into()),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("doorbell: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check_health() -> Result<(), Box<dyn Error>> {
    let port = config::listen_port(config::from_env)?;
    Ok(healthcheck::check(port)?)
}

// One thread is enough for one poll a minute, and keeps memory use low.
#[tokio::main(flavor = "current_thread")]
async fn run() -> Result<(), Box<dyn Error>> {
    let config = Config::load(config::from_env)?;
    start_logging(config.log_level);

    let storage = Storage::open(&config.database_path)?;
    let metrics = Arc::new(Metrics::new());
    let health = Arc::new(Health::new(config.poll_interval, config.router.timeout));
    let status = Arc::new(Status::new(config.poll_interval, config.time_zone.clone()));
    let listener = TcpListener::bind(("0.0.0.0", config.listen_port)).await?;
    info!(
        version = doorbell::version(),
        port = config.listen_port,
        "started"
    );

    let shutdown = CancellationToken::new();
    let monitor = Monitor::new(
        &config,
        storage,
        metrics.clone(),
        health.clone(),
        status.clone(),
    )?;
    let server = http::serve(listener, metrics, health, status, shutdown.clone());
    let mut server = tokio::spawn(server);
    let mut polling = tokio::spawn(monitor.run(shutdown.clone()));

    // Either task ending early is a failure: exit, so that the container restarts.
    tokio::select! {
        signal = stop_signal() => signal?,
        result = &mut server => {
            result??;
            return Err("HTTP server stopped unexpectedly".into());
        }
        result = &mut polling => {
            result?;
            return Err("polling loop stopped unexpectedly".into());
        }
    }

    info!("shutting down");
    shutdown.cancel();
    polling.await?;
    server.await??;
    Ok(())
}

/// `LOG_LEVEL` applies to DoorBell only. Libraries are limited to warnings, because their debug
/// output could include the Telegram URL, which contains the bot token.
fn start_logging(level: LevelFilter) {
    let filter = Targets::new()
        .with_target("doorbell", level)
        .with_default(level.min(LevelFilter::WARN));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_ansi(false))
        .with(filter)
        .init();
}

#[cfg(unix)]
async fn stop_signal() -> std::io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn stop_signal() -> std::io::Result<()> {
    tokio::signal::ctrl_c().await
}
