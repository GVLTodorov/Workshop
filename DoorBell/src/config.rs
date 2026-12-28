//! Configuration from environment variables (reqs.md, Section 7).

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use jiff::SignedDuration;
use jiff::tz::TimeZone;
use thiserror::Error;
use tracing::level_filters::LevelFilter;

const MIN_POLL_INTERVAL: Duration = Duration::from_secs(10);

/// Messages name the variable but never repeat its value, which could be a secret.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{0} is required")]
    Missing(&'static str),
    #[error("{name} is invalid: expected {expected}")]
    Invalid {
        name: &'static str,
        expected: &'static str,
    },
}

/// A password or token. `Debug` hides the value so that it can't reach a log.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[hidden]")
    }
}

#[derive(Debug, Clone)]
pub struct RouterConfig {
    pub address: String,
    pub port: u16,
    pub user: String,
    pub password: Secret,
    pub use_tls: bool,
    pub insecure_skip_verify: bool,
    pub timeout: Duration,
    /// Router interfaces to accept ARP entries from. Empty means all.
    pub interfaces: Vec<String>,
    /// DHCP servers to accept leases from. Empty means all.
    pub dhcp_servers: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct TelegramConfig {
    /// Always the real service. It is a field, and not a variable, only so that tests can change it.
    pub api_url: String,
    pub bot_token: Secret,
    pub chat_id: String,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub router: RouterConfig,
    pub telegram: TelegramConfig,
    pub poll_interval: Duration,
    pub listen_port: u16,
    pub database_path: PathBuf,
    pub log_level: LevelFilter,
    pub time_zone: TimeZone,
}

impl Config {
    /// `get` returns a variable's value. It is a parameter so that tests don't change the real
    /// environment.
    pub fn load(get: impl Fn(&'static str) -> Option<String>) -> Result<Self, ConfigError> {
        let use_tls = boolean(&get, "MIKROTIK_USE_TLS")?;
        let poll_interval = duration(&get, "POLL_INTERVAL", Duration::from_secs(60))?;
        if poll_interval < MIN_POLL_INTERVAL {
            return Err(ConfigError::Invalid {
                name: "POLL_INTERVAL",
                expected: "at least 10s",
            });
        }

        Ok(Self {
            router: RouterConfig {
                address: required(&get, "MIKROTIK_ADDRESS")?,
                port: port(&get, "MIKROTIK_API_PORT", if use_tls { 8729 } else { 8728 })?,
                user: required(&get, "MIKROTIK_USER")?,
                password: Secret(required(&get, "MIKROTIK_PASSWORD")?),
                use_tls,
                insecure_skip_verify: boolean(&get, "MIKROTIK_INSECURE_SKIP_VERIFY")?,
                timeout: duration(&get, "MIKROTIK_TIMEOUT", Duration::from_secs(10))?,
                interfaces: list(&get, "INTERFACES"),
                dhcp_servers: list(&get, "DHCP_SERVERS"),
            },
            telegram: TelegramConfig {
                api_url: "https://api.telegram.org".to_owned(),
                bot_token: Secret(required(&get, "TELEGRAM_BOT_TOKEN")?),
                chat_id: required(&get, "TELEGRAM_CHAT_ID")?,
            },
            poll_interval,
            listen_port: listen_port(&get)?,
            database_path: optional(&get, "DATABASE_PATH")
                .unwrap_or_else(|| "/data/doorbell.db".to_owned())
                .into(),
            log_level: log_level(&get)?,
            time_zone: time_zone(&get)?,
        })
    }
}

/// Reads one variable from the process environment.
pub fn from_env(name: &'static str) -> Option<String> {
    std::env::var(name).ok()
}

/// Separate from [`Config::load`] because `doorbell healthcheck` needs only the port.
pub fn listen_port(get: impl Fn(&'static str) -> Option<String>) -> Result<u16, ConfigError> {
    port(&get, "LISTEN_PORT", 8080)
}

type Get<'a> = &'a dyn Fn(&'static str) -> Option<String>;

/// An empty value counts as unset, because Compose passes `NAME=` for a blank entry.
fn optional(get: Get, name: &'static str) -> Option<String> {
    get(name).filter(|value| !value.trim().is_empty())
}

fn required(get: Get, name: &'static str) -> Result<String, ConfigError> {
    optional(get, name).ok_or(ConfigError::Missing(name))
}

fn boolean(get: Get, name: &'static str) -> Result<bool, ConfigError> {
    match optional(get, name).as_deref() {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(ConfigError::Invalid {
            name,
            expected: "true or false",
        }),
    }
}

fn port(get: Get, name: &'static str, default: u16) -> Result<u16, ConfigError> {
    match optional(get, name).map(|value| value.parse()) {
        None => Ok(default),
        Some(Ok(port)) if port != 0 => Ok(port),
        Some(_) => Err(ConfigError::Invalid {
            name,
            expected: "a port from 1 to 65535",
        }),
    }
}

fn duration(get: Get, name: &'static str, default: Duration) -> Result<Duration, ConfigError> {
    let Some(value) = optional(get, name) else {
        return Ok(default);
    };
    value
        .parse::<SignedDuration>()
        .ok()
        .and_then(|parsed| Duration::try_from(parsed).ok())
        .filter(|parsed| !parsed.is_zero())
        .ok_or(ConfigError::Invalid {
            name,
            expected: "a duration such as 30s or 5m",
        })
}

fn list(get: Get, name: &'static str) -> Vec<String> {
    optional(get, name)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

fn log_level(get: Get) -> Result<LevelFilter, ConfigError> {
    match optional(get, "LOG_LEVEL").as_deref() {
        Some("error") => Ok(LevelFilter::ERROR),
        Some("warn") => Ok(LevelFilter::WARN),
        None | Some("info") => Ok(LevelFilter::INFO),
        Some("debug") => Ok(LevelFilter::DEBUG),
        Some(_) => Err(ConfigError::Invalid {
            name: "LOG_LEVEL",
            expected: "error, warn, info, or debug",
        }),
    }
}

fn time_zone(get: Get) -> Result<TimeZone, ConfigError> {
    match optional(get, "TZ") {
        None => Ok(TimeZone::UTC),
        Some(name) => TimeZone::get(&name).map_err(|_| ConfigError::Invalid {
            name: "TZ",
            expected: "a time zone name such as Europe/Sofia",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIRED: [(&str, &str); 5] = [
        ("MIKROTIK_ADDRESS", "192.168.88.1"),
        ("MIKROTIK_USER", "doorbell"),
        ("MIKROTIK_PASSWORD", "router-secret"),
        ("TELEGRAM_BOT_TOKEN", "telegram-secret"),
        ("TELEGRAM_CHAT_ID", "42"),
    ];

    /// Loads the required variables plus `extra`, where a later entry replaces an earlier one.
    fn load(extra: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::load(|name| {
            let mut entries = extra.iter().rev().chain(&REQUIRED);
            entries
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn applies_the_documented_defaults() {
        let config = load(&[]).unwrap();

        assert_eq!(config.router.port, 8728);
        assert!(!config.router.use_tls);
        assert!(!config.router.insecure_skip_verify);
        assert_eq!(config.router.timeout, Duration::from_secs(10));
        assert!(config.router.interfaces.is_empty());
        assert!(config.router.dhcp_servers.is_empty());
        assert_eq!(config.poll_interval, Duration::from_secs(60));
        assert_eq!(config.listen_port, 8080);
        assert_eq!(config.database_path, PathBuf::from("/data/doorbell.db"));
        assert_eq!(config.log_level, LevelFilter::INFO);
        assert_eq!(config.time_zone, TimeZone::UTC);
    }

    #[test]
    fn missing_or_empty_required_values_are_rejected() {
        for (name, _) in REQUIRED {
            assert_eq!(load(&[(name, "")]).unwrap_err(), ConfigError::Missing(name));
        }
    }

    #[test]
    fn invalid_values_are_rejected() {
        for (name, value) in [
            ("MIKROTIK_USE_TLS", "yes"),
            ("MIKROTIK_INSECURE_SKIP_VERIFY", "1"),
            ("MIKROTIK_API_PORT", "0"),
            ("MIKROTIK_TIMEOUT", "0s"),
            ("POLL_INTERVAL", "9s"),
            ("POLL_INTERVAL", "-60s"),
            ("POLL_INTERVAL", "soon"),
            ("LISTEN_PORT", "70000"),
            ("LOG_LEVEL", "loud"),
            ("TZ", "Mars/Olympus"),
        ] {
            let error = load(&[(name, value)]).unwrap_err();
            assert!(
                matches!(error, ConfigError::Invalid { name: n, .. } if n == name),
                "{name}={value} gave {error:?}"
            );
        }
    }

    #[test]
    fn tls_changes_the_default_port_only() {
        let tls = ("MIKROTIK_USE_TLS", "true");
        assert_eq!(load(&[tls]).unwrap().router.port, 8729);
        let explicit = load(&[tls, ("MIKROTIK_API_PORT", "9000")]).unwrap();
        assert_eq!(explicit.router.port, 9000);
    }

    #[test]
    fn lists_are_split_and_trimmed() {
        let config = load(&[("INTERFACES", "bridge, vlan20,,")]).unwrap();
        assert_eq!(config.router.interfaces, ["bridge", "vlan20"]);
    }

    #[test]
    fn debug_output_hides_secrets() {
        let output = format!("{:?}", load(&[]).unwrap());
        assert!(!output.contains("router-secret"));
        assert!(!output.contains("telegram-secret"));
    }
}
