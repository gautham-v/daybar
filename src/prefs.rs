//! The few settings daybar keeps, in the app's own `NSUserDefaults` domain
//! (`com.gauthamv.daybar` when running from the bundle).
//!
//! A switch for each extra in the menu bar, and the world-clock cities.
//! Nothing here is cached: every read goes to `NSUserDefaults`, which is
//! already an in-memory store, so the "···" menu's checkmarks always agree
//! with what was last written.

use objc2_foundation::{NSArray, NSString, NSUserDefaults};

use crate::clocks::{self, Cities};

const SHOW_CLOCKS: &str = "ShowClocks";
const SHOW_LOW_BATTERY: &str = "ShowLowBattery";
const SHOW_NEXT_MEETING: &str = "ShowNextMeeting";
const SHOW_SLACK: &str = "ShowSlackUnread";
const SHOW_DOCS: &str = "ShowRecentDocs";
const DOCS_TAB_MARKER: &str = "DocsTabMarker";
const SLACK_COMMAND: &str = "SlackCommand";
const NOTES_FOLDER: &str = "NotesFolder";
const CLOCKS_HOME: &str = "ClocksHome";
const CLOCKS_CITIES: &str = "ClocksCities";

/// Read a switch that is on until someone turns it off. `boolForKey` alone
/// cannot tell "never set" from "off".
fn flag(key: &str) -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str(key);
    defaults.objectForKey(&key).is_none() || defaults.boolForKey(&key)
}

/// Read a switch that is off until someone turns it on.
fn opt_in(key: &str) -> bool {
    NSUserDefaults::standardUserDefaults().boolForKey(&NSString::from_str(key))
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

/// Whether the next meeting is written beside the calendar glyph.
pub fn show_next_meeting() -> bool {
    flag(SHOW_NEXT_MEETING)
}

pub fn set_show_next_meeting(on: bool) {
    set_flag(SHOW_NEXT_MEETING, on);
}

/// Whether waiting Slack messages get a menu bar item. Off until asked for:
/// not everyone runs Slack.
pub fn show_slack() -> bool {
    opt_in(SHOW_SLACK)
}

pub fn set_show_slack(on: bool) {
    set_flag(SHOW_SLACK, on);
}

/// Whether the recent Google Docs item is in the menu bar. Off until asked
/// for, because it reads the browser's history.
pub fn show_docs() -> bool {
    opt_in(SHOW_DOCS)
}

pub fn set_show_docs(on: bool) {
    set_flag(SHOW_DOCS, on);
}

/// The command that says who is waiting in Slack and drafts replies (see
/// the `slack` module for what it is run with and must print): a program and
/// its fixed arguments, split on spaces, with a leading `~/` meaning the
/// home folder. Unset, a click on the Slack item just opens Slack. There is
/// no switch for it in the menu:
/// `defaults write com.gauthamv.daybar SlackCommand "<program> <arguments>"`.
pub fn slack_command() -> Option<Vec<String>> {
    let raw = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(SLACK_COMMAND))?
        .to_string();
    split_command(&raw, std::env::var("HOME").ok().as_deref())
}

/// Split a command line on white space, expanding `~/` at the start of a
/// word against `home`. `None` when there is nothing in it.
pub fn split_command(raw: &str, home: Option<&str>) -> Option<Vec<String>> {
    let words: Vec<String> = raw
        .split_whitespace()
        .map(|word| match (word.strip_prefix("~/"), home) {
            (Some(rest), Some(home)) => format!("{}/{rest}", home.trim_end_matches('/')),
            _ => word.to_string(),
        })
        .collect();
    (!words.is_empty()).then_some(words)
}

/// A fragment to put on a document's address when opening it, for a browser
/// set up to switch to the tab already showing that document (see
/// `docs::Doc::open_url`). There is no switch for it in the menu:
/// `defaults write com.gauthamv.daybar DocsTabMarker <fragment>`.
pub fn docs_tab_marker() -> Option<String> {
    NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(DOCS_TAB_MARKER))
        .map(|s| s.to_string())
        .filter(|s| !s.trim().is_empty())
}

/// The name of whoever is logged in, as macOS has it ("Ada Lovelace"). Not a
/// setting, but the same kind of read: the menu bar label drops it from
/// titles like "Ada / Grace".
pub fn user_name() -> String {
    objc2_foundation::NSFullUserName().to_string()
}

/// The folder of meeting notes, for the Prep and Notes buttons on an event.
/// Not in the menu; set it with
/// `defaults write com.gauthamv.daybar NotesFolder <folder>`. A leading `~`
/// is the home folder. `DAYBAR_NOTES_FOLDER` in the environment wins, for
/// previews that run outside the bundle.
pub fn notes_folder() -> Option<std::path::PathBuf> {
    let text = std::env::var("DAYBAR_NOTES_FOLDER").ok().or_else(|| {
        NSUserDefaults::standardUserDefaults()
            .stringForKey(&NSString::from_str(NOTES_FOLDER))
            .map(|s| s.to_string())
    })?;
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let path = match text.strip_prefix("~/") {
        Some(rest) => std::path::PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => std::path::PathBuf::from(text),
    };
    Some(path)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_is_split_on_spaces_and_its_home_folder_filled_in() {
        assert_eq!(
            split_command("~/bin/helper  slack", Some("/Users/ada")),
            Some(vec![
                "/Users/ada/bin/helper".to_string(),
                "slack".to_string()
            ])
        );
        // Only a leading "~/" is the home folder.
        assert_eq!(
            split_command("/usr/local/bin/helper a~/b", Some("/Users/ada")),
            Some(vec![
                "/usr/local/bin/helper".to_string(),
                "a~/b".to_string()
            ])
        );
        assert_eq!(
            split_command("~/helper", None),
            Some(vec!["~/helper".to_string()])
        );
        assert_eq!(split_command("   ", Some("/Users/ada")), None);
    }
}
