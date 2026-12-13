//! Battery levels of the Mac and the accessories macOS knows about.
//!
//! The source is `pmset -g accps`, the same list the Batteries widget shows:
//! the internal battery plus any keyboard, mouse, trackpad or headphones that
//! report a level to the system. An accessory that does not report one (many
//! third-party Bluetooth mice) is simply not in the list, and there is nothing
//! here that can add it.
//!
//! `pmset` is run rather than linked against because the accessory half of the
//! power-source API is private; the command's output has been stable for years
//! and the parser below is covered by tests against real output.

use std::process::Command;

/// A device is "low" under this many percent.
pub const LOW_BELOW: u8 = 20;

/// What a device is, for its glyph and its short name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mac,
    Keyboard,
    Mouse,
    Trackpad,
    Headphones,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// A short name: "This Mac", "Keyboard", or the device's own name when
    /// its kind is not recognised.
    pub name: String,
    pub kind: Kind,
    pub percent: u8,
    /// Charging, or full and on power.
    pub charging: bool,
}

impl Device {
    /// Low enough to be worth a menu bar item. A device that is already
    /// charging is not: there is nothing left to do about it.
    pub fn is_low(&self) -> bool {
        self.percent < LOW_BELOW && !self.charging
    }

    /// `"Keyboard 74%"`, with `", charging"` when it is.
    pub fn summary(&self) -> String {
        if self.charging && self.percent < 100 {
            format!("{} {}%, charging", self.name, self.percent)
        } else {
            format!("{} {}%", self.name, self.percent)
        }
    }
}

/// The devices that should be in the menu bar right now.
pub fn low(devices: &[Device]) -> Vec<&Device> {
    devices.iter().filter(|d| d.is_low()).collect()
}

/// Read the current levels. Empty when `pmset` cannot be run.
pub fn read() -> Vec<Device> {
    Command::new("/usr/bin/pmset")
        .args(["-g", "accps"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| parse_pmset(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

/// Fixed levels for `DAYBAR_STUB` runs and the preview: one low device, so the
/// menu bar item and the red line in the panel both have something to show.
pub fn stub() -> Vec<Device> {
    let device = |name: &str, kind, percent, charging| Device {
        name: name.to_string(),
        kind,
        percent,
        charging,
    };
    vec![
        device("This Mac", Kind::Mac, 100, true),
        device("Keyboard", Kind::Keyboard, 74, false),
        device("Mouse", Kind::Mouse, 15, false),
    ]
}

/// Parse `pmset -g accps`. Each device is a line like
///
/// ```text
///  -InternalBattery-0 (id=36175971)    100%; charged; 0:00 remaining present: true
///  -Magic Keyboard (id=-809697280)    74%; discharging present: true
/// ```
///
/// Lines that do not fit (the "Now drawing from" header, a device that is not
/// present, one without a percentage) are skipped.
pub fn parse_pmset(output: &str) -> Vec<Device> {
    output.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<Device> {
    let line = line.trim_start().strip_prefix('-')?;
    let (raw_name, rest) = line.split_once(" (id=")?;
    let (_, state) = rest.split_once(')')?;
    if state.contains("present: false") {
        return None;
    }
    let (level, status) = state.split_once('%')?;
    let percent: u8 = level.trim().parse::<u32>().ok()?.min(100) as u8;
    // After the percentage: "; charged; 0:00 remaining present: true".
    let status = status
        .trim_start_matches(';')
        .trim()
        .split(';')
        .next()
        .unwrap_or("")
        .to_lowercase();
    let charging = status.starts_with("charging")
        || status.starts_with("charged")
        || status.starts_with("finishing charge")
        || status.starts_with("ac attached");

    let kind = kind_of(raw_name);
    let name = match kind {
        Kind::Mac => "This Mac".to_string(),
        Kind::Keyboard => "Keyboard".to_string(),
        Kind::Mouse => "Mouse".to_string(),
        Kind::Trackpad => "Trackpad".to_string(),
        Kind::Headphones => "Headphones".to_string(),
        Kind::Other => raw_name.trim().to_string(),
    };
    Some(Device {
        name,
        kind,
        percent,
        charging,
    })
}

fn kind_of(raw_name: &str) -> Kind {
    let name = raw_name.to_lowercase();
    if name.starts_with("internalbattery") {
        Kind::Mac
    } else if name.contains("keyboard") {
        Kind::Keyboard
    } else if name.contains("mouse") {
        Kind::Mouse
    } else if name.contains("trackpad") {
        Kind::Trackpad
    } else if ["airpods", "headphone", "beats", "buds"]
        .iter()
        .any(|word| name.contains(word))
    {
        Kind::Headphones
    } else {
        Kind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=36175971)\t100%; charged; 0:00 remaining present: true\n -Someone\u{fffd}s Magic Keyboard (id=-809697280)\t74%; discharging present: true\n";

    #[test]
    fn real_output_gives_the_mac_and_the_keyboard() {
        let devices = parse_pmset(REAL);
        assert_eq!(devices.len(), 2);
        assert_eq!(
            devices[0],
            Device {
                name: "This Mac".into(),
                kind: Kind::Mac,
                percent: 100,
                charging: true
            }
        );
        assert_eq!(
            devices[1],
            Device {
                name: "Keyboard".into(),
                kind: Kind::Keyboard,
                percent: 74,
                charging: false
            }
        );
        assert!(low(&devices).is_empty());
    }

    #[test]
    fn a_low_device_is_listed_until_it_is_charging() {
        let out = " -Magic Mouse (id=1)\t15%; discharging present: true\n -Magic Trackpad (id=2)\t9%; charging present: true\n";
        let devices = parse_pmset(out);
        assert_eq!(devices[0].kind, Kind::Mouse);
        assert!(devices[0].is_low());
        assert_eq!(devices[1].kind, Kind::Trackpad);
        assert!(devices[1].charging);
        assert!(!devices[1].is_low());
        let low = low(&devices);
        assert_eq!(low.len(), 1);
        assert_eq!(low[0].summary(), "Mouse 15%");
        assert_eq!(devices[1].summary(), "Trackpad 9%, charging");
    }

    #[test]
    fn the_threshold_is_exclusive() {
        let at = |percent| Device {
            name: "Mouse".into(),
            kind: Kind::Mouse,
            percent,
            charging: false,
        };
        assert!(at(19).is_low());
        assert!(!at(20).is_low());
    }

    #[test]
    fn lines_that_are_not_devices_are_skipped() {
        let out = "Now drawing from 'Battery Power'\n -Thing (id=3)\tno level here present: true\n -Gone (id=4)\t50%; discharging present: false\n -UPS 1500 (id=5)\t88%; AC attached; not charging present: true\n\n";
        let devices = parse_pmset(out);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].name, "UPS 1500");
        assert_eq!(devices[0].kind, Kind::Other);
        assert!(devices[0].charging);
        assert!(parse_pmset("").is_empty());
    }

    #[test]
    fn the_stub_has_exactly_one_low_device() {
        assert_eq!(low(&stub()).len(), 1);
    }
}
