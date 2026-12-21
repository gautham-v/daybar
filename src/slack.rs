//! Slack messages that are waiting: how many, read from the badge on Slack's
//! Dock icon, and optionally who from, with a reply drafted on request.
//!
//! Slack badges its icon with a number for direct messages and mentions, and
//! with a dot when there is only other unread activity. LaunchServices keeps
//! that badge as the app's `StatusLabel`, and `lsappinfo` prints it, so there
//! is no Slack account, token or extra permission involved. The cost is that
//! the badge is all there is: a count, not who the messages are from.
//!
//! `lsappinfo info -long` is the form that prints it. `-only StatusLabel`
//! prints nothing on macOS 27 even while a badge is showing, and `-all` lists
//! every running app without any of their keys.
//!
//! Who the messages are from, and a draft reply, come from a command the
//! owner of the Mac names in a setting (see `prefs::slack_command`). Daybar
//! does not talk to Slack itself; it runs
//!
//! ```text
//! <command> list <count>     who is waiting, as JSON
//! <command> draft <id>       draft a reply to one of them, as JSON
//! ```
//!
//! and shows what they print. The rest of this file is that contract, the
//! state of the menu, and what the menu says for each state.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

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
        .args(["info", "-long", SLACK_BUNDLE_ID])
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

/// Open the link the list gave for a message, with whatever handles it. A
/// `slack://channel?team=…&id=…&message=…` link takes the Slack app to the
/// conversation; handed an `https` permalink the app only comes forward, so
/// that form goes to the browser like any other address.
pub fn open_message(url: &str) {
    if url.is_empty() {
        return open();
    }
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}

/// Parse `lsappinfo info -long <bundle id>`. The line of interest is
///
/// ```text
/// "StatusLabel"={ "label"="3" }
/// ```
///
/// with an empty label while the icon has no badge, and nothing printed at
/// all while Slack is not running.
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

// ── Who is waiting, and drafts ───────────────────────────────────────────────

/// Where a reply to one waiting message stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Reply {
    /// Not asked for.
    #[default]
    None,
    /// The draft command is running.
    Drafting,
    /// Drafted; this is the text.
    Ready(String),
    /// The draft command failed.
    Failed,
}

/// One message waiting for a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    /// The command's own name for the message, handed back to `draft`.
    pub id: String,
    pub who: String,
    /// "Direct message", "#launch", "Group message".
    pub place: String,
    /// What they wrote.
    pub text: String,
    /// A link that opens the conversation; see [`open_message`].
    pub url: String,
    pub reply: Reply,
}

/// How long the commands may run before they are stopped.
const LIST_LIMIT: Duration = Duration::from_secs(3 * 60);
const DRAFT_LIMIT: Duration = Duration::from_secs(8 * 60);

/// Ask the command who is waiting. `None` when it fails or prints something
/// else.
pub fn list(command: &[String], count: u32) -> Option<Vec<Waiting>> {
    run(command, &["list", &count.to_string()], LIST_LIMIT).and_then(|out| parse_list(&out))
}

/// Ask the command to draft a reply to one message. `None` when it fails or
/// comes back with no draft.
pub fn draft(command: &[String], id: &str) -> Option<String> {
    run(command, &["draft", id], DRAFT_LIMIT).and_then(|out| parse_draft(&out))
}

/// Run `command` with `args` added and return what it printed, when it exits
/// cleanly inside `limit`.
fn run(command: &[String], args: &[&str], limit: Duration) -> Option<String> {
    let (program, fixed) = command.split_first()?;
    let mut child = Command::new(program)
        .args(fixed)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Read on a thread of its own, so a chatty command never fills the pipe
    // and stalls while this one is only watching the clock.
    let mut pipe = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut out = String::new();
        let _ = pipe.read_to_string(&mut out);
        out
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < limit => {
                std::thread::sleep(Duration::from_millis(200));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out = reader.join().ok()?;
    status.filter(|s| s.success()).map(|_| out)
}

/// The `list` answer:
///
/// ```text
/// {"messages":[{"id":"…","who":"Maya Chen","where":"Direct message",
///               "text":"…","url":"https://…","draft":"…"}]}
/// ```
///
/// `id` and `who` are needed; `draft` is there when one was written before.
pub fn parse_list(output: &str) -> Option<Vec<Waiting>> {
    let value: Value = serde_json::from_str(output.trim()).ok()?;
    let messages = value.get("messages")?.as_array()?;
    let field = |entry: &Value, key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .map(one_line)
            .unwrap_or_default()
    };
    Some(
        messages
            .iter()
            .filter_map(|entry| {
                let id = field(entry, "id");
                let who = field(entry, "who");
                if id.is_empty() || who.is_empty() {
                    return None;
                }
                let draft = field(entry, "draft");
                Some(Waiting {
                    id,
                    who,
                    place: field(entry, "where"),
                    text: field(entry, "text"),
                    url: field(entry, "url"),
                    reply: if draft.is_empty() {
                        Reply::None
                    } else {
                        Reply::Ready(draft)
                    },
                })
            })
            .collect(),
    )
}

/// The `draft` answer: `{"draft":"…"}`. Anything else in it is ignored.
pub fn parse_draft(output: &str) -> Option<String> {
    let value: Value = serde_json::from_str(output.trim()).ok()?;
    let draft = one_line(value.get("draft")?.as_str()?);
    (!draft.is_empty()).then_some(draft)
}

/// A menu row holds one line: runs of white space, line breaks included,
/// become one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A fresh list, keeping what is already known about the replies to messages
/// that are still on it.
pub fn merge(old: &[Waiting], fresh: Vec<Waiting>) -> Vec<Waiting> {
    fresh
        .into_iter()
        .map(|mut row| {
            if let Some(known) = old.iter().find(|w| w.id == row.id) {
                if known.reply != Reply::None {
                    row.reply = known.reply.clone();
                }
            }
            row
        })
        .collect()
}

/// Whether the list of who is waiting has been asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Listing {
    /// No command is set, or it has not been run yet.
    #[default]
    Idle,
    Running,
    Done,
    Failed,
}

/// Everything the Slack item shows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub badge: Badge,
    pub rows: Vec<Waiting>,
    pub listing: Listing,
}

/// The small mark on the item's corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// Messages are waiting.
    Dot,
    /// A draft is being written.
    Working,
    /// Every draft asked for is ready, and at least one is.
    Ready,
}

/// What a click on a row of the menu does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Draft a reply to the message with this id.
    Draft(String),
    /// Draft a reply to every message that has none.
    DraftAll,
    /// Ask again who is waiting.
    Refresh,
    /// Open the conversation this link points into.
    Open(String),
    OpenSlack,
}

pub struct MenuRow {
    pub title: String,
    /// At the right edge: what a click does.
    pub detail: String,
    /// Under the title: their message, or the draft once there is one.
    pub subtitle: String,
    pub action: Action,
}

pub struct Menu {
    pub heading: String,
    pub rows: Vec<MenuRow>,
    /// Shown in place of the rows when there are none.
    pub empty: String,
    pub extra: Vec<(String, Action)>,
}

/// The longest a row's second line gets before it is cut.
const SUBTITLE_CHARS: usize = 64;

impl State {
    pub fn mark(&self) -> Mark {
        if self.rows.iter().any(|w| w.reply == Reply::Drafting) {
            Mark::Working
        } else if self.rows.iter().any(|w| matches!(w.reply, Reply::Ready(_))) {
            Mark::Ready
        } else {
            Mark::Dot
        }
    }

    /// The ids of the messages a "draft all" would draft.
    pub fn undrafted(&self) -> Vec<String> {
        self.rows
            .iter()
            .filter(|w| matches!(w.reply, Reply::None | Reply::Failed))
            .map(|w| w.id.clone())
            .collect()
    }

    pub fn set_reply(&mut self, id: &str, reply: Reply) {
        if let Some(row) = self.rows.iter_mut().find(|w| w.id == id) {
            row.reply = reply;
        }
    }

    /// The item's tooltip.
    pub fn summary(&self) -> String {
        let ready = self
            .rows
            .iter()
            .filter(|w| matches!(w.reply, Reply::Ready(_)))
            .count();
        match (self.mark(), ready) {
            (Mark::Working, _) => "Drafting a reply\u{2026}".to_string(),
            (Mark::Ready, 1) => "1 draft ready in Slack".to_string(),
            (Mark::Ready, n) => format!("{n} drafts ready in Slack"),
            (Mark::Dot, _) => self.badge.summary(),
        }
    }

    pub fn menu(&self) -> Menu {
        let rows: Vec<MenuRow> = self
            .rows
            .iter()
            .map(|w| {
                let title = if w.place.is_empty() {
                    w.who.clone()
                } else {
                    format!("{} \u{b7} {}", w.who, w.place)
                };
                let (detail, subtitle, action) = match &w.reply {
                    Reply::None => ("Draft", w.text.clone(), Action::Draft(w.id.clone())),
                    Reply::Failed => ("Try again", w.text.clone(), Action::Draft(w.id.clone())),
                    Reply::Drafting => (
                        "Drafting\u{2026}",
                        w.text.clone(),
                        Action::Open(w.url.clone()),
                    ),
                    Reply::Ready(draft) => (
                        "Open",
                        format!("Draft: {draft}"),
                        Action::Open(w.url.clone()),
                    ),
                };
                MenuRow {
                    title,
                    detail: detail.to_string(),
                    subtitle: cut(&subtitle, SUBTITLE_CHARS),
                    action,
                }
            })
            .collect();

        let empty = match self.listing {
            Listing::Running => "Finding who is waiting\u{2026}",
            Listing::Failed => "Couldn\u{2019}t read Slack",
            Listing::Idle | Listing::Done => "Nothing here needs a reply",
        };

        let mut extra = Vec::new();
        let undrafted = self.undrafted().len();
        if undrafted >= 2 {
            let label = if undrafted == self.rows.len() {
                format!("Draft all {undrafted}")
            } else {
                format!("Draft the other {undrafted}")
            };
            extra.push((label, Action::DraftAll));
        }
        if self.listing != Listing::Running {
            extra.push(("Refresh".to_string(), Action::Refresh));
        }
        extra.push(("Open Slack".to_string(), Action::OpenSlack));

        Menu {
            heading: if self.listing == Listing::Running && !self.rows.is_empty() {
                "Waiting on you \u{b7} checking\u{2026}".to_string()
            } else {
                "Waiting on you".to_string()
            },
            rows,
            empty: empty.to_string(),
            extra,
        }
    }
}

/// `text` cut to `max` characters, with an ellipsis when something was lost.
fn cut(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.truncate(kept.trim_end().len());
    kept.push('\u{2026}');
    kept
}

/// The list for `DAYBAR_STUB` runs.
pub fn stub_list() -> Vec<Waiting> {
    let row = |id: &str, who: &str, place: &str, text: &str| Waiting {
        id: id.to_string(),
        who: who.to_string(),
        place: place.to_string(),
        text: text.to_string(),
        url: String::new(),
        reply: Reply::None,
    };
    vec![
        row(
            "1",
            "Maya Chen",
            "Direct message",
            "Are we still on for the review on Thursday?",
        ),
        row(
            "2",
            "Sam Okafor",
            "#launch",
            "Can you look at the rollout plan before lunch?",
        ),
        row(
            "3",
            "Priya Nair",
            "Group message",
            "Which of the two dates works for you?",
        ),
    ]
}

/// The draft for `DAYBAR_STUB` runs, after a pause long enough to see.
pub fn stub_draft() -> Option<String> {
    std::thread::sleep(Duration::from_secs(3));
    Some("Yes, Thursday works. I\u{2019}ll bring the numbers.".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real output of `lsappinfo info -long` on macOS 27 for an app badged
    // "7", cut to the lines around the label.
    const REAL: &str = "\"ApplicationType\"=\"Foreground\"\n\"BundleIdentifierLowerCase\"=\"com.tinyspeck.slackmacgap\"\n\"LSDisplayName\"=\"Slack\"\n\"LSExecutableFileName\"=\"Slack\"\n\"StatusLabel\"={ \"label\"=\"7\" }\n\"LSASN\"=ASN:0x0-0x3776773:\n";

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
        assert_eq!(stub_list().len(), 3);
    }

    const LIST: &str = r##"{"messages":[
        {"id":"C1:10.5","who":"Maya Chen","where":"Direct message",
         "text":"Are we still on\nfor Thursday?","url":"https://example.slack.com/archives/C1/p105"},
        {"id":"C2:11.0","who":"Sam Okafor","where":"#launch","text":"Plan?","url":"","draft":"Looking now."},
        {"id":"","who":"No id"},
        {"who":"Also no id"}
    ]}"##;

    #[test]
    fn a_list_is_read_and_rows_without_an_id_or_a_name_are_dropped() {
        let rows = parse_list(LIST).expect("valid");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, "C1:10.5");
        assert_eq!(rows[0].place, "Direct message");
        assert_eq!(rows[0].text, "Are we still on for Thursday?");
        assert_eq!(rows[0].reply, Reply::None);
        assert_eq!(rows[1].reply, Reply::Ready("Looking now.".to_string()));
    }

    #[test]
    fn output_that_is_not_the_list_is_a_failure_and_an_empty_list_is_not() {
        assert_eq!(parse_list("not json"), None);
        assert_eq!(parse_list("{\"error\":\"signed out\"}"), None);
        assert_eq!(parse_list("{\"messages\":[]}"), Some(Vec::new()));
    }

    #[test]
    fn a_draft_is_read_and_an_empty_one_is_a_failure() {
        assert_eq!(
            parse_draft("{\"draft\":\"Yes, Thursday works.\",\"note\":\"checked the doc\"}\n"),
            Some("Yes, Thursday works.".to_string())
        );
        assert_eq!(parse_draft("{\"draft\":\"  \"}"), None);
        assert_eq!(parse_draft("{\"note\":\"nothing to say\"}"), None);
        assert_eq!(parse_draft(""), None);
    }

    fn listed() -> State {
        State {
            badge: Badge::Count(3),
            rows: stub_list(),
            listing: Listing::Done,
        }
    }

    #[test]
    fn a_fresh_list_keeps_drafts_for_messages_still_waiting() {
        let mut state = listed();
        state.set_reply("1", Reply::Ready("Yes.".to_string()));
        state.set_reply("2", Reply::Drafting);
        // Message 3 was answered; a new one came in.
        let mut fresh = stub_list();
        fresh.retain(|w| w.id != "3");
        fresh.push(Waiting {
            id: "4".to_string(),
            ..stub_list()[0].clone()
        });
        let merged = merge(&state.rows, fresh);
        assert_eq!(
            merged.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            ["1", "2", "4"]
        );
        assert_eq!(merged[0].reply, Reply::Ready("Yes.".to_string()));
        assert_eq!(merged[1].reply, Reply::Drafting);
        assert_eq!(merged[2].reply, Reply::None);
    }

    #[test]
    fn the_mark_follows_the_drafts() {
        let mut state = listed();
        assert_eq!(state.mark(), Mark::Dot);
        assert_eq!(state.summary(), "3 direct messages or mentions in Slack");
        state.set_reply("1", Reply::Ready("Yes.".to_string()));
        assert_eq!(state.mark(), Mark::Ready);
        assert_eq!(state.summary(), "1 draft ready in Slack");
        state.set_reply("2", Reply::Drafting);
        assert_eq!(state.mark(), Mark::Working);
        state.set_reply("2", Reply::Failed);
        assert_eq!(state.mark(), Mark::Ready);
    }

    #[test]
    fn each_row_says_what_a_click_does() {
        let mut state = listed();
        state.set_reply("2", Reply::Drafting);
        state.set_reply("3", Reply::Ready("The 14th.".to_string()));
        let menu = state.menu();
        assert_eq!(menu.heading, "Waiting on you");
        assert_eq!(menu.rows[0].title, "Maya Chen \u{b7} Direct message");
        assert_eq!(menu.rows[0].detail, "Draft");
        assert_eq!(menu.rows[0].action, Action::Draft("1".to_string()));
        assert_eq!(
            menu.rows[0].subtitle,
            "Are we still on for the review on Thursday?"
        );
        assert_eq!(menu.rows[1].detail, "Drafting\u{2026}");
        assert_eq!(menu.rows[2].detail, "Open");
        assert_eq!(menu.rows[2].subtitle, "Draft: The 14th.");
        assert!(matches!(menu.rows[2].action, Action::Open(_)));
    }

    #[test]
    fn draft_all_is_offered_for_two_or_more_and_counts_what_is_left() {
        let labels = |state: &State| {
            state
                .menu()
                .extra
                .into_iter()
                .map(|(label, _)| label)
                .collect::<Vec<_>>()
        };
        let mut state = listed();
        assert_eq!(labels(&state), ["Draft all 3", "Refresh", "Open Slack"]);
        state.set_reply("1", Reply::Ready("Yes.".to_string()));
        assert_eq!(
            labels(&state),
            ["Draft the other 2", "Refresh", "Open Slack"]
        );
        state.set_reply("2", Reply::Drafting);
        assert_eq!(labels(&state), ["Refresh", "Open Slack"]);
        assert_eq!(state.undrafted(), ["3"]);
    }

    #[test]
    fn an_empty_menu_says_why() {
        let mut state = State {
            badge: Badge::Count(2),
            rows: Vec::new(),
            listing: Listing::Running,
        };
        assert_eq!(state.menu().empty, "Finding who is waiting\u{2026}");
        // No point offering a second run while one is going.
        assert_eq!(state.menu().extra.len(), 1);
        state.listing = Listing::Failed;
        assert_eq!(state.menu().empty, "Couldn\u{2019}t read Slack");
        state.listing = Listing::Done;
        assert_eq!(state.menu().empty, "Nothing here needs a reply");
    }

    #[test]
    fn a_long_second_line_is_cut() {
        let long = "word ".repeat(40);
        let shown = cut(long.trim(), 20);
        assert!(shown.chars().count() <= 20);
        assert!(shown.ends_with('\u{2026}'));
        assert_eq!(cut("short", 20), "short");
    }
}
