//! Guesses what a device is from its name and DHCP class (reqs.md, Section 3.5).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Phone,
    Tablet,
    Tv,
    Pc,
    Camera,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum System {
    Android,
    Windows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Guess {
    pub kind: Kind,
    /// Only when it supports the guess.
    system: Option<System>,
}

/// Returns `None` if there is no clue, or if the clues disagree.
pub fn guess(name: &str, class_id: Option<&str>) -> Option<Guess> {
    let name = name.to_lowercase();
    let words: Vec<&str> = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    // Watches run Android too, and would be taken for a phone.
    if words.contains(&"watch") {
        return None;
    }

    let system = class_id.and_then(system);
    let kind = match (kind_from_name(&words), system) {
        (Some(Kind::Phone), Some(System::Windows)) | (Some(Kind::Pc), Some(System::Android)) => {
            return None;
        }
        // The name wins, because some cameras claim to be Windows.
        (Some(kind), _) => kind,
        (None, Some(System::Android)) => Kind::Phone,
        (None, Some(System::Windows)) => Kind::Pc,
        (None, None) => return None,
    };
    let supports = matches!(
        (kind, system),
        (Kind::Phone | Kind::Tablet | Kind::Tv, Some(System::Android))
            | (Kind::Pc, Some(System::Windows))
    );
    Some(Guess {
        kind,
        system: system.filter(|_| supports),
    })
}

fn system(class_id: &str) -> Option<System> {
    if class_id.starts_with("android-dhcp") {
        Some(System::Android)
    } else if class_id.starts_with("MSFT ") {
        Some(System::Windows)
    } else {
        None
    }
}

/// The order matters: "Xiaomi TV" is not a phone, and neither is "Pixel Tablet".
fn kind_from_name(words: &[&str]) -> Option<Kind> {
    let any = |list: &[&str]| words.iter().any(|word| list.contains(word));

    if any(&["camera", "cam", "ipcam", "webcam", "cctv", "ipc"]) || is_tapo_camera(words) {
        Some(Kind::Camera)
    } else if any(&["tizen", "bravia", "roku", "chromecast"])
        || words.iter().any(|word| word.ends_with("tv"))
    {
        Some(Kind::Tv)
    } else if any(&["ipad", "tablet", "tab", "pad"]) {
        Some(Kind::Tablet)
    } else if is_phone(words) {
        Some(Kind::Phone)
    } else if any(&[
        "pc",
        "desktop",
        "laptop",
        "notebook",
        "workstation",
        "thinkpad",
        "thinkcentre",
        "ideapad",
        "latitude",
        "elitebook",
        "probook",
        "zenbook",
        "vivobook",
        "macbook",
        "macbookpro",
        "macbookair",
        "imac",
        "mac",
    ]) {
        Some(Kind::Pc)
    } else {
        None
    }
}

fn is_phone(words: &[&str]) -> bool {
    words.iter().enumerate().any(|(index, word)| {
        let next = words.get(index + 1).copied().unwrap_or_default();
        match *word {
            "iphone" | "phone" | "smartphone" | "pixel" | "redmi" | "poco" | "oneplus" => true,
            // Both brands make much more than phones, so a phone's model has to follow.
            "xiaomi" | "mi" => next.len() <= 3 && next.starts_with(|c: char| c.is_ascii_digit()),
            "galaxy" => {
                matches!(next, "note" | "z")
                    || next
                        .strip_prefix(['a', 'f', 'm', 's'])
                        .is_some_and(|model| model.starts_with(|c: char| c.is_ascii_digit()))
            }
            _ => word.starts_with("pocophone"),
        }
    })
}

/// TP-Link Tapo cameras use only their model as the name, such as `C210`, `C320WS`, or `TC70`. In a
/// longer name, such as "Tapo C210", the brand has to be there too.
fn is_tapo_camera(words: &[&str]) -> bool {
    (words.len() == 1 || words.contains(&"tapo")) && words.iter().any(|word| is_tapo_model(word))
}

fn is_tapo_model(word: &str) -> bool {
    let (digits, rest) = if let Some(rest) = word.strip_prefix("tc") {
        (2..=3, rest)
    } else if let Some(rest) = word.strip_prefix('c') {
        (3..=3, rest)
    } else {
        return false;
    };
    let suffix = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    digits.contains(&(rest.len() - suffix.len())) && matches!(suffix, "" | "w" | "ws")
}

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Self::Phone | Self::Tablet => "📱",
            Self::Tv => "📺",
            Self::Pc => "💻",
            Self::Camera => "📷",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Phone => "phone",
            Self::Tablet => "tablet",
            Self::Tv => "TV",
            Self::Pc => "PC",
            Self::Camera => "camera",
        })
    }
}

impl fmt::Display for Guess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.system {
            Some(System::Android) => "Android",
            Some(System::Windows) => "Windows",
            None => "from its name",
        };
        write!(f, "probably a {} ({reason})", self.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANDROID: Option<&str> = Some("android-dhcp-14");
    const WINDOWS: Option<&str> = Some("MSFT 5.0");

    #[test]
    fn guesses_from_the_name_and_class() {
        for (name, class_id, expected) in [
            ("Xiaomi-15T-Pro", ANDROID, "probably a phone (Android)"),
            ("Xiaomi-13T-Pro", None, "probably a phone (from its name)"),
            ("21081111RG", ANDROID, "probably a phone (Android)"),
            ("unknown", ANDROID, "probably a phone (Android)"),
            (
                "POCOPHONEF1-POCOPHON",
                None,
                "probably a phone (from its name)",
            ),
            ("Marias-iPhone", None, "probably a phone (from its name)"),
            ("Galaxy-S23", None, "probably a phone (from its name)"),
            ("iPad", None, "probably a tablet (from its name)"),
            ("Galaxy-Tab-S9", ANDROID, "probably a tablet (Android)"),
            ("LGwebOSTV", None, "probably a TV (from its name)"),
            (
                "TIZEN",
                Some("udhcpc1.21.1"),
                "probably a TV (from its name)",
            ),
            ("Xiaomi TV Box S", ANDROID, "probably a TV (Android)"),
            ("RazerBlade", WINDOWS, "probably a PC (Windows)"),
            (
                "Lenovo-ThinkPad-E16-Gen-2",
                None,
                "probably a PC (from its name)",
            ),
            ("MacBook-Pro", None, "probably a PC (from its name)"),
            // These claim to be Windows.
            ("C230", WINDOWS, "probably a camera (from its name)"),
            ("IPC", WINDOWS, "probably a camera (from its name)"),
            (
                "TP-Link Tapo C230",
                WINDOWS,
                "probably a camera (from its name)",
            ),
            ("C320WS", None, "probably a camera (from its name)"),
            ("TC70", None, "probably a camera (from its name)"),
        ] {
            let guess = guess(name, class_id).map(|guess| guess.to_string());
            assert_eq!(guess.as_deref(), Some(expected), "{name}");
        }
    }

    #[test]
    fn stays_unknown_without_a_clear_clue() {
        for (name, class_id) in [
            ("unknown", None),
            ("", None),
            ("Samsung", Some("udhcpc1.21.1")),
            ("Synology", None),
            ("raspberrypi", None),
            ("zhimi-airpurifier-v7", None),
            ("Xiaomi-Router", None),
            ("Galaxy-Watch", ANDROID),
            ("c4", None),
            ("Room C210", None),
            ("Tapo-P110", None),
            ("unknown", Some("\u{1}1\u{FFFD}/3bP")),
            // The clues disagree.
            ("iPhone", WINDOWS),
            ("DESKTOP-1A2B3C", ANDROID),
        ] {
            assert_eq!(guess(name, class_id), None, "{name}");
        }
    }
}
