//! The text of the Telegram messages (reqs.md, Section 4), in Telegram's HTML format.

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::kind::{self, Guess};
use crate::router::{Source, UNKNOWN_NAME};
use crate::storage::Alert;

/// In UTF-16 code units, which is how Telegram counts.
const MAX_VALUE_LENGTH: usize = 64;

/// The most devices that fit in one message. Telegram allows 4096 characters, without the markup.
pub const MAX_DEVICES: usize = 20;

/// Sent every time the service starts.
pub fn started(version: &str) -> String {
    format!("🔔 <b>DoorBell has started</b>, version {}", code(version))
}

/// Sent once, after the first successful poll.
pub fn summary(devices: i64) -> String {
    let noun = if devices == 1 { "device" } else { "devices" };
    format!("🔔 <b>Now watching {devices} {noun}</b>")
}

pub fn new_device(alert: &Alert, time_zone: &TimeZone) -> String {
    let mut text = format!(
        "🔔 <b>New device</b>\nName: {}\nType: {}\nIP: {}\nMAC: {}\nSource: {}\nFirst seen: {}",
        name(alert),
        guess(alert).map_or("unknown".to_owned(), |guess| format!(
            "{} {guess}",
            guess.kind.icon()
        )),
        ip(alert),
        code(&alert.mac),
        source(alert),
        time(alert.first_seen, time_zone),
    );
    if is_randomised(&alert.mac) {
        text.push_str(
            "\n\n⚠️ The MAC address is randomised, so this may be a known phone using a new address.",
        );
    }
    text
}

/// One message for several devices, at most [`MAX_DEVICES`].
pub fn new_devices(alerts: &[Alert], time_zone: &TimeZone) -> String {
    let mut text = format!("🔔 <b>{} new devices</b>", alerts.len());
    for alert in alerts {
        text.push_str(&format!(
            "\n\n{}{}\n{} · {}\n{}{} · {}",
            name(alert),
            if is_randomised(&alert.mac) {
                " ⚠️ randomised MAC"
            } else {
                ""
            },
            ip(alert),
            code(&alert.mac),
            // Shorter than in a message of its own, so that the largest message still fits.
            guess(alert).map_or(String::new(), |guess| format!(
                "{} {}? · ",
                guess.kind.icon(),
                guess.kind
            )),
            source(alert),
            time(alert.first_seen, time_zone),
        ));
    }
    text
}

fn guess(alert: &Alert) -> Option<Guess> {
    kind::guess(&alert.name, alert.class_id.as_deref())
}

fn name(alert: &Alert) -> String {
    code(&alert.name)
}

fn ip(alert: &Alert) -> String {
    alert.ip.as_deref().map_or("unknown".to_owned(), code)
}

fn source(alert: &Alert) -> &'static str {
    match alert.source {
        Source::Dhcp => "DHCP lease",
        Source::Arp => "ARP table",
    }
}

/// `seconds` since the Unix epoch, as a date and time.
pub(crate) fn time(seconds: i64, time_zone: &TimeZone) -> String {
    Timestamp::from_second(seconds)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned_datetime(time_zone.clone())
        .strftime("%Y-%m-%d %H:%M %Z")
        .to_string()
}

/// True for a locally administered address. Phones use these to avoid being tracked.
pub(crate) fn is_randomised(mac: &str) -> bool {
    mac.get(..2)
        .and_then(|byte| u8::from_str_radix(byte, 16).ok())
        .is_some_and(|byte| byte & 0b10 != 0)
}

/// Makes a value from the network safe to show. `<code>` also stops Telegram from turning a name
/// such as `example.com` or `@someone` into a link.
pub(crate) fn code(value: &str) -> String {
    format!("<code>{}</code>", escape(&shorten(&clean(value))))
}

/// For text between tags only: quotes stay as they are, so the result isn't safe in an attribute.
pub(crate) fn escape(value: &str) -> String {
    let mut escaped = String::new();
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

/// Replaces line breaks and characters that change the text direction, with which a name could
/// imitate other lines of the message.
fn clean(value: &str) -> String {
    let is_unsafe = |c: char| {
        c.is_control()
            || matches!(c, '\u{200E}' | '\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
    };
    let value = value.replace(is_unsafe, " ");
    let value = value.trim();
    if value.is_empty() {
        UNKNOWN_NAME.to_owned()
    } else {
        value.to_owned()
    }
}

fn shorten(value: &str) -> String {
    if value.encode_utf16().count() <= MAX_VALUE_LENGTH {
        return value.to_owned();
    }
    let mut length = 1; // for the ellipsis
    let mut short: String = value
        .chars()
        .take_while(|c| {
            length += c.len_utf16();
            length <= MAX_VALUE_LENGTH
        })
        .collect();
    short.push('…');
    short
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alert(name: &str, mac: &str) -> Alert {
        Alert {
            mac: mac.to_owned(),
            name: name.to_owned(),
            ip: Some("10.0.0.5".to_owned()),
            source: Source::Dhcp,
            class_id: None,
            first_seen: 1_798_482_009,
        }
    }

    #[test]
    fn a_new_device_message_has_every_detail() {
        let sofia = TimeZone::get("Europe/Sofia").unwrap();
        assert_eq!(
            new_device(&alert("phone", "00:11:22:33:44:55"), &sofia),
            "🔔 <b>New device</b>\n\
             Name: <code>phone</code>\n\
             Type: 📱 probably a phone (from its name)\n\
             IP: <code>10.0.0.5</code>\n\
             MAC: <code>00:11:22:33:44:55</code>\n\
             Source: DHCP lease\n\
             First seen: 2026-12-28 20:20 EET"
        );
    }

    #[test]
    fn the_type_is_shown_if_there_is_a_clue() {
        let mut device = alert("x1", "00:11:22:33:44:55");
        let text = new_device(&device, &TimeZone::UTC);
        assert!(text.contains("\nType: unknown\n"), "{text}");
        let text = new_devices(std::slice::from_ref(&device), &TimeZone::UTC);
        assert!(text.contains("\nDHCP lease · "), "{text}");

        device.class_id = Some("MSFT 5.0".to_owned());
        let text = new_device(&device, &TimeZone::UTC);
        assert!(
            text.contains("\nType: 💻 probably a PC (Windows)\n"),
            "{text}"
        );
        let text = new_devices(&[device], &TimeZone::UTC);
        assert!(text.contains("\n💻 PC? · DHCP lease · "), "{text}");
    }

    #[test]
    fn randomised_addresses_are_pointed_out() {
        for (mac, expected) in [
            ("00:11:22:33:44:55", false),
            ("AC:11:22:33:44:55", false),
            ("01:11:22:33:44:55", false),
            ("02:11:22:33:44:55", true),
            ("D6:11:22:33:44:55", true),
            ("AA:11:22:33:44:55", true),
            ("FE:11:22:33:44:55", true),
            ("", false),
        ] {
            assert_eq!(is_randomised(mac), expected, "{mac}");
        }
        let text = new_device(&alert("phone", "D6:11:22:33:44:55"), &TimeZone::UTC);
        assert!(text.contains("randomised"));
    }

    #[test]
    fn names_cannot_add_markup_or_lines() {
        assert_eq!(
            code("<a href='x'>&amp;</a>"),
            "<code>&lt;a href='x'&gt;&amp;amp;&lt;/a&gt;</code>"
        );
        assert_eq!(code("tv\nIP: 1.2.3.4"), "<code>tv IP: 1.2.3.4</code>");
        assert_eq!(code("a\u{202E}b"), "<code>a b</code>");
        assert_eq!(code("\n\u{0}"), "<code>unknown</code>");
    }

    #[test]
    fn long_names_are_shortened() {
        assert_eq!(shorten(&"a".repeat(64)), "a".repeat(64));
        assert_eq!(shorten(&"a".repeat(65)), "a".repeat(63) + "…");
        assert_eq!(shorten(&"😀".repeat(40)), "😀".repeat(31) + "…");
    }

    #[test]
    fn the_largest_message_fits() {
        let mut longest = alert(&("😀".repeat(100) + " camera"), "D6:11:22:33:44:55");
        longest.ip = Some("2001:0db8:0000:0000:0000:0000:0000:0001".to_owned());
        let text = new_devices(&vec![longest; MAX_DEVICES], &TimeZone::UTC);
        let shown = ["<b>", "</b>", "<code>", "</code>"]
            .iter()
            .fold(text, |text, tag| text.replace(tag, ""));
        assert!(shown.encode_utf16().count() <= 4096);
    }

    #[test]
    fn the_start_message_has_the_version() {
        assert_eq!(
            started("v1.2.3"),
            "🔔 <b>DoorBell has started</b>, version <code>v1.2.3</code>"
        );
    }

    #[test]
    fn the_summary_counts_devices() {
        assert_eq!(summary(1), "🔔 <b>Now watching 1 device</b>");
        assert_eq!(summary(34), "🔔 <b>Now watching 34 devices</b>");
    }
}
