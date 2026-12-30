//! The HTML of the status page (reqs.md, Section 6).

use std::net::IpAddr;

use crate::kind;
use crate::message::{code, escape, is_randomised, time};
use crate::metrics::Metrics;
use crate::status::{Snapshot, Status};
use crate::storage::KnownDevice;

const STYLE: &str = include_str!("page.css");

/// Shown when the pointer is over the tag.
const RANDOMISED_HELP: &str = "This device hides its real MAC address for privacy, as most phones do. \
                               If it changes the address, it is reported as a new device.";

const DAY: i64 = 24 * 60 * 60;

struct Headline {
    /// The CSS class, which sets the color.
    level: &'static str,
    mark: &'static str,
    title: &'static str,
    /// HTML, already escaped.
    error: Option<String>,
}

/// `now` is in seconds since the Unix epoch.
pub fn render(status: &Status, metrics: &Metrics, is_alive: bool, now: i64) -> String {
    let latest = status.latest();
    let has_run = latest.is_some();
    let snapshot = latest.unwrap_or_default();

    let Headline {
        level,
        mark,
        title,
        error,
    } = headline(&snapshot, has_run, is_alive);
    let error = error.map_or(String::new(), |e| format!("<p class=\"error\">{e}</p>"));
    let last_check = match snapshot.last_success {
        Some(at) => format!("Last successful check {}", ago(now - at)),
        None => "No successful check since the start".to_owned(),
    };

    // Until a poll succeeds, nothing is known about who is connected.
    let online = match snapshot.last_success {
        Some(_) => snapshot.present.len().to_string(),
        None => "–".to_owned(),
    };
    let is_current = is_alive && snapshot.poll_error.is_none();
    let (online_label, devices_title) = if is_current {
        ("Online now", "Devices")
    } else {
        (
            "Online at last success",
            "Devices at the last successful check",
        )
    };
    let known = if has_run {
        snapshot.devices.len().to_string()
    } else {
        "–".to_owned()
    };

    format!(
        "<!DOCTYPE html>\n\
         <html lang=\"en\">\n\
         <head>\n\
         <meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta http-equiv=\"refresh\" content=\"30\">\n\
         <title>{title} · DoorBell</title>\n\
         <link rel=\"icon\" href=\"/icon.svg\" type=\"image/svg+xml\">\n\
         <style>\n{STYLE}</style>\n\
         </head>\n\
         <body>\n\
         <header><img src=\"/icon.svg\" alt=\"\"><h1>DoorBell</h1><span>{version}</span></header>\n\
         <main>\n\
         <section class=\"status {level}\"><div class=\"mark\" aria-hidden=\"true\">{mark}</div>\
         <div><h2>{title}</h2>{error}<p>{last_check} · checks every {interval} s</p></div></section>\n\
         <dl class=\"tiles\">\n\
         <div><dt>{online_label}</dt><dd>{online}</dd></div>\n\
         <div><dt>Known devices</dt><dd>{known}</dd></div>\n\
         <div><dt>New since start</dt><dd>{new}</dd></div>\n\
         <div><dt>Alerts waiting</dt><dd>{waiting}</dd></div>\n\
         </dl>\n\
         <h2 class=\"title\">{devices_title}</h2>\n\
         <div class=\"devices\">{devices}</div>\n\
         </main>\n\
         <footer>\n\
         <p>Started {started} ({started_ago}). Failed checks since then: \
         {poll_failures}. Failed Telegram requests: {alert_failures}.</p>\n\
         <p><a href=\"/metrics\">Metrics</a> · <a href=\"/healthz\">Health</a></p>\n\
         </footer>\n\
         </body>\n\
         </html>\n",
        version = escape(&crate::version()),
        interval = status.poll_interval.as_secs(),
        new = metrics.new_devices.get(),
        waiting = metrics.alerts_pending.get(),
        devices = devices(&snapshot, status, now),
        started = time(status.started_at, &status.time_zone),
        started_ago = ago(now - status.started_at),
        poll_failures = metrics.poll_failures.get(),
        alert_failures = metrics.alert_failures.get(),
    )
}

/// The most serious problem, if there is one.
fn headline(snapshot: &Snapshot, has_run: bool, is_alive: bool) -> Headline {
    let (level, mark, title, error) = if !is_alive {
        ("critical", "!", "Checking has stopped", None)
    } else if !has_run {
        ("starting", "…", "Starting", None)
    } else if let Some(error) = &snapshot.poll_error {
        ("critical", "!", "The last check failed", Some(error))
    } else if let Some(error) = &snapshot.telegram_error {
        ("warning", "!", "Telegram messages are delayed", Some(error))
    } else {
        ("good", "✓", "Watching the network", None)
    };
    Headline {
        level,
        mark,
        title,
        error: error.map(|error| escape(error)),
    }
}

fn devices(snapshot: &Snapshot, status: &Status, now: i64) -> String {
    if snapshot.devices.is_empty() {
        return "<p class=\"empty\">No devices yet.</p>".to_owned();
    }

    let is_online = |device: &KnownDevice| snapshot.present.contains(&device.mac);
    let mut devices: Vec<_> = snapshot.devices.iter().collect();
    // As numbers, so that .9 comes before .10. Devices without an address go last. An offline device
    // can have an old address that another one uses now, so the online one goes first.
    devices.sort_by_cached_key(|device| {
        let ip: Option<IpAddr> = device.ip.as_deref().and_then(|ip| ip.parse().ok());
        (
            ip.is_none(),
            ip,
            !is_online(device),
            device.name.to_lowercase(),
        )
    });

    let mut html =
        "<table>\n<thead><tr><th>Name</th><th>Type</th><th>Status</th><th>IP address</th>\
                    <th>MAC address</th><th>First seen</th></tr></thead>\n<tbody>\n"
            .to_owned();
    for device in devices {
        html.push_str(&row(device, is_online(device), status, now));
    }
    html.push_str("</tbody>\n</table>");
    html
}

fn row(device: &KnownDevice, is_online: bool, status: &Status, now: i64) -> String {
    let mut tags = String::new();
    if !device.baseline && now - device.first_seen < DAY {
        tags.push_str("<span class=\"tag new\">new</span>");
    }
    if is_randomised(&device.mac) {
        tags.push_str(&format!(
            "<span class=\"tag help\" title=\"{RANDOMISED_HELP}\">randomised MAC</span>"
        ));
    }
    let kind = match kind::guess(&device.name, device.class_id.as_deref()) {
        Some(guess) => format!(
            "<td class=\"type\" title=\"{guess}\">{} <span>{}</span></td>",
            guess.kind.icon(),
            guess.kind
        ),
        None => "<td class=\"type unknown\" title=\"unknown\">–</td>".to_owned(),
    };
    let state = if is_online {
        "<span class=\"online\">Online</span>".to_owned()
    } else {
        format!(
            "<span class=\"offline\" title=\"{}\">Seen {}</span>",
            time(device.last_seen, &status.time_zone),
            ago(now - device.last_seen),
        )
    };
    format!(
        "<tr><td>{}{tags}</td>{kind}<td class=\"state when\">{state}</td><td class=\"address\">{}</td>\
         <td class=\"address\">{}</td><td class=\"first when\">{}</td></tr>\n",
        code(&device.name),
        device.ip.as_deref().map_or("–".to_owned(), code),
        code(&device.mac),
        time(device.first_seen, &status.time_zone),
    )
}

/// How long ago something was, rounded down. The clock can be set back, so it can be negative.
fn ago(seconds: i64) -> String {
    let (count, unit) = match seconds {
        ..5 => return "just now".to_owned(),
        5..60 => (seconds, "second"),
        60..3600 => (seconds / 60, "minute"),
        3600..DAY => (seconds / 3600, "hour"),
        DAY.. => (seconds / DAY, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural} ago")
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use jiff::tz::TimeZone;

    use super::*;

    const NOW: i64 = 1_798_482_009;

    fn device(mac: &str, name: &str) -> KnownDevice {
        KnownDevice {
            mac: mac.to_owned(),
            name: name.to_owned(),
            ip: Some("10.0.0.5".to_owned()),
            class_id: None,
            first_seen: NOW - 3 * DAY,
            last_seen: NOW - 2 * 3600,
            baseline: true,
        }
    }

    fn healthy() -> Snapshot {
        Snapshot {
            last_success: Some(NOW - 12),
            ..Snapshot::default()
        }
    }

    fn show(snapshot: Option<Snapshot>, is_alive: bool) -> String {
        let status = Status::new(Duration::from_secs(60), TimeZone::UTC);
        if let Some(snapshot) = snapshot {
            status.publish(snapshot);
        }
        render(&status, &Metrics::new(), is_alive, NOW)
    }

    #[test]
    fn the_headline_is_the_most_serious_problem() {
        let telegram = Snapshot {
            telegram_error: Some("no <answer>".to_owned()),
            ..healthy()
        };
        let router = Snapshot {
            poll_error: Some("login timed out".to_owned()),
            ..telegram.clone()
        };
        for (snapshot, is_alive, title, error) in [
            (None, true, "Starting", ""),
            (Some(healthy()), true, "Watching the network", ""),
            (
                Some(telegram),
                true,
                "Telegram messages are delayed",
                "no &lt;answer&gt;",
            ),
            (
                Some(router.clone()),
                true,
                "The last check failed",
                "login timed out",
            ),
            (Some(router), false, "Checking has stopped", ""),
        ] {
            let html = show(snapshot, is_alive);
            assert!(html.contains(&format!("<h2>{title}</h2>")), "{title}");
            assert!(html.contains(error), "{title}");
        }
    }

    #[test]
    fn devices_are_ordered_by_ip_address() {
        let with_ip = |mac: &str, name: &str, ip: Option<&str>| KnownDevice {
            ip: ip.map(str::to_owned),
            ..device(mac, name)
        };
        let mut snapshot = healthy();
        snapshot.devices = vec![
            with_ip("00:00:00:00:00:01", "nowhere", None),
            with_ip("00:00:00:00:00:02", "hundred", Some("10.0.0.100")),
            with_ip("00:00:00:00:00:03", "a-former-ten", Some("10.0.0.10")),
            with_ip("00:00:00:00:00:04", "ten", Some("10.0.0.10")),
            with_ip("00:00:00:00:00:05", "nine", Some("10.0.0.9")),
        ];
        snapshot.present = ["00:00:00:00:00:02", "00:00:00:00:00:04"]
            .map(str::to_owned)
            .into();
        let html = show(Some(snapshot), true);

        let mut names = ["nine", "ten", "a-former-ten", "hundred", "nowhere"];
        let expected = names;
        names.sort_by_key(|name| html.find(&format!("<code>{name}</code>")).unwrap());
        assert_eq!(names, expected);
        assert!(html.contains("<dt>Online now</dt><dd>2</dd>"));
        assert!(html.contains("<dt>Known devices</dt><dd>5</dd>"));
        assert_eq!(html.matches("Seen 2 hours ago").count(), 3);
        assert!(html.contains("Last successful check 12 seconds ago"));
    }

    #[test]
    fn nobody_is_counted_as_online_or_offline_before_the_first_success() {
        let snapshot = Snapshot {
            poll_error: Some("connection failed".to_owned()),
            devices: vec![device("00:00:00:00:00:01", "tv")],
            ..Snapshot::default()
        };
        let html = show(Some(snapshot), true);
        assert!(html.contains("<dt>Online at last success</dt><dd>–</dd>"));
        assert!(html.contains("No successful check since the start"));
    }

    #[test]
    fn only_recent_alerts_are_new() {
        let tags = |baseline: bool, age: i64| {
            let status = Status::new(Duration::from_secs(60), TimeZone::UTC);
            let mut device = device("00:00:00:00:00:01", "tv");
            device.baseline = baseline;
            device.first_seen = NOW - age;
            row(&device, true, &status, NOW).contains("tag new")
        };
        assert!(tags(false, 60));
        assert!(!tags(false, DAY));
        assert!(!tags(true, 60));
    }

    #[test]
    fn the_type_is_shown_if_there_is_a_clue() {
        let status = Status::new(Duration::from_secs(60), TimeZone::UTC);
        let mut device = device("00:00:00:00:00:01", "x1");
        assert!(row(&device, true, &status, NOW).contains("title=\"unknown\">–</td>"));
        device.class_id = Some("MSFT 5.0".to_owned());
        let html = row(&device, true, &status, NOW);
        assert!(html.contains("title=\"probably a PC (Windows)\">💻 <span>PC</span></td>"));
    }

    #[test]
    fn device_names_cannot_add_markup() {
        let mut snapshot = healthy();
        snapshot.devices = vec![device("D6:00:00:00:00:01", "<script>alert(1)</script>")];
        let html = show(Some(snapshot), true);
        assert!(!html.contains("<script"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains(&format!("title=\"{RANDOMISED_HELP}\">randomised MAC<")));
    }

    #[test]
    fn times_are_rounded_down() {
        for (seconds, expected) in [
            (-10, "just now"),
            (5, "5 seconds ago"),
            (119, "1 minute ago"),
            (7199, "1 hour ago"),
            (DAY, "1 day ago"),
            (10 * DAY, "10 days ago"),
        ] {
            assert_eq!(ago(seconds), expected);
        }
    }
}
