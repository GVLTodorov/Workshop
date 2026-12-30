//! DoorBell: sends a Telegram message when an unknown device joins the home network.

pub mod config;
pub mod healthcheck;
pub mod http;
pub mod kind;
pub mod message;
pub mod metrics;
pub mod monitor;
pub mod page;
pub mod router;
pub mod routeros;
pub mod status;
pub mod storage;
pub mod telegram;

/// The release, such as `v1.2.3`, or `dev` for a build that isn't one. Releases are git tags, so the
/// pipeline passes the number to the container build, and `Cargo.toml` doesn't have it.
pub fn version() -> String {
    version_label(option_env!("DOORBELL_VERSION"))
}

fn version_label(release: Option<&str>) -> String {
    match release {
        None | Some("") => "dev".to_owned(),
        Some(release) => format!("v{release}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_releases_have_a_number() {
        assert_eq!(version_label(Some("1.2.3")), "v1.2.3");
        assert_eq!(version_label(Some("")), "dev");
        assert_eq!(version_label(None), "dev");
    }
}
