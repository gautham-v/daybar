//! The few settings daybar keeps, in the app's own `NSUserDefaults` domain
//! (`com.gauthamv.daybar` when running from the bundle).
//!
//! Two switches for the extra menu bar items, and the world-clock cities.
//! Nothing here is cached: every read goes to `NSUserDefaults`, which is
//! already an in-memory store, so the "···" menu's checkmarks always agree
//! with what was last written.

use objc2_foundation::{NSArray, NSString, NSUserDefaults};

use crate::clocks::{self, Cities};

const SHOW_CLOCKS: &str = "ShowClocks";
const SHOW_LOW_BATTERY: &str = "ShowLowBattery";
const CLOCKS_HOME: &str = "ClocksHome";
const CLOCKS_CITIES: &str = "ClocksCities";

/// Read a switch that is on until someone turns it off. `boolForKey` alone
/// cannot tell "never set" from "off".
fn flag(key: &str) -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(key);
    defaults.objectForKey(&key).is_none() || defaults.boolForKey(&key)
}

fn set_flag(key: &str, on: bool) {
    NSUserDefaults::standardUserDefaults().setBool_forKey(on, &NSString::from_str(key));
}

/// Whether the world clocks item is in the menu bar.
pub fn show_clocks() -> bool {
    flag(SHOW_CLOCKS)
}

pub fn set_show_clocks(on: bool) {
    set_flag(SHOW_CLOCKS, on);
}

/// Whether a low device gets a menu bar item.
pub fn show_low_battery() -> bool {
    flag(SHOW_LOW_BATTERY)
}

pub fn set_show_low_battery(on: bool) {
    set_flag(SHOW_LOW_BATTERY, on);
}

/// The saved world-clock list, with home in the Mac's current zone.
pub fn load_cities() -> Cities {
    let defaults = NSUserDefaults::standardUserDefaults();
    let home = defaults
        .stringForKey(&NSString::from_str(CLOCKS_HOME))
        .map(|s| s.to_string());
    let others: Vec<String> = defaults
        .stringArrayForKey(&NSString::from_str(CLOCKS_CITIES))
        .map(|lines| lines.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    Cities::from_saved(clocks::system_zone(), home.as_deref(), &others)
}

pub fn save_cities(cities: &Cities) {
    let defaults = NSUserDefaults::standardUserDefaults();
    let home = NSString::from_str(&cities.home.to_line());
    let lines: Vec<_> = cities
        .others
        .iter()
        .map(|c| NSString::from_str(&c.to_line()))
        .collect();
    let lines = NSArray::from_retained_slice(&lines);
    // Safety: a string and an array of strings are both property-list types,
    // which is all `setObject:forKey:` asks for.
    unsafe {
        defaults.setObject_forKey(Some(&home), &NSString::from_str(CLOCKS_HOME));
        defaults.setObject_forKey(Some(&lines), &NSString::from_str(CLOCKS_CITIES));
    }
}
