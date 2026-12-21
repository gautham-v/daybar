//! How many Slack messages are waiting, read from the badge on Slack's Dock
//! icon.
//!
//! Slack badges its icon with a number for direct messages and mentions, and
//! with a dot when there is only other unread activity. LaunchServices keeps
//! that badge as the app's `StatusLabel`, and `lsappinfo` prints it, so there
//! is no Slack account, token or extra permission involved. The cost is that
//! the badge is all there is: a count, not who the messages are from.
//!
//! `lsappinfo info -all` is used rather than `-only StatusLabel`: on macOS 27
//! the narrower form prints nothing even while a badge is showing.

use std::process::Command;

const SLACK_BUNDLE_ID: &str = "com.tinyspeck.slackmacgap";

/// What Slack's Dock icon is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Badge {
    /// No badge: nothing unread, or Slack is not running.
    #[default]
    None,
    /// A dot: unread activity, none of it a direct message or a mention.
    Unread,
    /// A number: this many direct messages and mentions.
    Count(u32),
}

impl Badge {
    /// Direct messages and mentions waiting, when there are any. This is what
    /// earns the menu bar item; channel activity alone does not.
    pub fn waiting(self) -> Option<u32> {
        match self {
            Badge::Count(n) if n > 0 => Some(n),
            _ => None,
        }
    }

    /// The item's tooltip: `"3 direct messages or mentions in Slack"`.
    pub fn summary(self) -> String {
        match self.waiting() {
            Some(1) => "1 direct message or mention in Slack".to_string(),
            Some(n) => format!("{n} direct messages or mentions in Slack"),
            None => String::new(),
        }
    }
}

/// Read the badge. [`Badge::None`] when `lsappinfo` cannot be run.
pub fn read() -> Badge {
    Command::new("/usr/bin/lsappinfo")
        .args(["info", "-all", "Slack"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| parse(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
}

/// The badge for `DAYBAR_STUB` runs: something to show.
pub fn stub() -> Badge {
    Badge::Count(3)
}

/// Bring Slack to the front.
pub fn open() {
    let _ = Command::new("/usr/bin/open")
        .args(["-b", SLACK_BUNDLE_ID])
        .spawn();
}

/// Parse `lsappinfo info -all Slack`. The line of interest is
///
/// ```text
///     "StatusLabel"={ "label"="3" }
/// ```
///
/// and is missing altogether while the icon has no badge.
pub fn parse(output: &str) -> Badge {
    let Some((_, rest)) = output.split_once("\"StatusLabel\"") else {
        return Badge::None;
    };
    // Stay on the StatusLabel line, so a later key's value is never read.
    let line = rest.lines().next().unwrap_or("");
    let Some((_, value)) = line.split_once("\"label\"=\"") else {
        return Badge::None;
    };
    let label = value.split('"').next().unwrap_or("").trim();
    if label.is_empty() {
        return Badge::None;
    }
    // "3", and "99+" once Slack stops counting.
    match label.trim_end_matches('+').parse::<u32>() {
        Ok(0) => Badge::None,
        Ok(n) => Badge::Count(n),
        Err(_) => Badge::Unread,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real output on macOS 27 from an app badged "7", cut to the lines around
    // the label.
    const REAL: &str = "\"Slack\" ASN:0x0-0x3776773: \n    bundle path=\"/Applications/Slack.app\"\n\"LSDisplayName\"=\"Slack\"\n\"LSExecutableFileName\"=\"Slack\"\n\"StatusLabel\"={ \"label\"=\"7\" }\n\"LSASN\"=ASN:0x0-0x3776773:\n";

    #[test]
    fn a_number_is_a_count_of_direct_messages_and_mentions() {
        assert_eq!(parse(REAL), Badge::Count(7));
        assert_eq!(parse(REAL).waiting(), Some(7));
        assert_eq!(
            parse(REAL).summary(),
            "7 direct messages or mentions in Slack"
        );
        assert_eq!(
            Badge::Count(1).summary(),
            "1 direct message or mention in Slack"
        );
        assert_eq!(
            parse("\"StatusLabel\"={ \"label\"=\"99+\" }"),
            Badge::Count(99)
        );
    }

    #[test]
    fn a_dot_is_unread_activity_and_does_not_count_as_waiting() {
        let dot = parse("\"StatusLabel\"={ \"label\"=\"\u{2022}\" }\n");
        assert_eq!(dot, Badge::Unread);
        assert_eq!(dot.waiting(), None);
        assert_eq!(dot.summary(), "");
    }

    #[test]
    fn no_badge_no_slack_or_an_empty_label_is_none() {
        assert_eq!(parse(""), Badge::None);
        assert_eq!(parse("\"LSDisplayName\"=\"Slack\"\n"), Badge::None);
        assert_eq!(parse("\"StatusLabel\"={ \"label\"=\"\" }"), Badge::None);
        assert_eq!(parse("\"StatusLabel\"={ \"label\"=\"0\" }"), Badge::None);
        assert_eq!(
            parse("\"StatusLabel\"=[ NULL ]\n\"Other\"={ \"label\"=\"4\" }"),
            Badge::None
        );
    }

    #[test]
    fn the_stub_has_messages_waiting() {
        assert!(stub().waiting().is_some());
    }
}
