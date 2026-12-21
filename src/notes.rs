//! Meeting notes kept as Markdown files, found for an event so its expanded
//! row can offer **Prep** and **Notes** buttons, and so an attendee the
//! calendar only knows by address can be shown by name.
//!
//! Nothing is configured per note. A note belongs to a day when its file name
//! starts with the date (`2026-12-21-maya-prep.md`) or its front matter has
//! `date: 2026-12-21`. It is a prep note when the front matter says
//! `type: prep` or the name ends in `prep`, and a meeting note otherwise.
//! Among a day's notes, the one for an event is the one that shares the most
//! with it: a time in its first heading or in a `transcript:` file name that
//! is the event's start, words of the file name in the event's title, and
//! names on its `with:` line among the title and the attendees.
//!
//! The folder is read on a background thread and cached, so nothing here
//! holds up drawing.

use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration as StdDuration, Instant};

use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::model::Event;

/// How much of a file is read: the front matter and the first heading.
const HEAD_BYTES: u64 = 2048;
/// Folders deeper than this under the notes folder are not read.
const MAX_DEPTH: usize = 4;
/// A stop for a folder that turns out to be someone's whole disk.
const MAX_FILES: usize = 5000;
/// How long a read of the folder is trusted before it is read again.
const FRESH_FOR: StdDuration = StdDuration::from_secs(20);
/// A note's time may be off the event's start by this much: a recording
/// started a minute early is still that meeting's.
const TIME_SLACK_MINUTES: i64 = 10;
/// Words that say what kind of meeting it is, not which one.
const COMMON_WORDS: &[&str] = &[
    "and", "the", "with", "for", "call", "chat", "sync", "intro", "prep", "notes", "meeting",
    "weekly", "monthly", "daily", "review", "standup", "check", "catch",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Written before the meeting.
    Prep,
    /// Written after it.
    Meeting,
}

/// One note file, as far as matching it to an event needs.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub path: PathBuf,
    pub date: NaiveDate,
    pub kind: Kind,
    /// Lowercase words of the file name, without the date and `prep`.
    name_words: Vec<String>,
    /// The people on the `with:` line, as written.
    people: Vec<String>,
    /// Times of day found in the first heading and in `transcript:` names.
    times: Vec<NaiveTime>,
}

/// Every dated note under the notes folder.
#[derive(Debug, Default, PartialEq)]
pub struct Index {
    notes: Vec<Note>,
    /// Each name seen on a `with:` line, once.
    people: Vec<String>,
}

impl Index {
    /// Read the notes under `root`. A folder that cannot be read gives an
    /// empty index, which shows as no buttons and addresses left as they are.
    pub fn scan(root: &Path) -> Self {
        let mut files = Vec::new();
        collect(root, 0, &mut files);
        files.sort();
        let notes = files
            .iter()
            .filter_map(|path| {
                let mut head = String::new();
                fs::File::open(path)
                    .ok()?
                    .take(HEAD_BYTES)
                    .read_to_string(&mut head)
                    .ok();
                parse(path, &head)
            })
            .collect();
        Self::from_notes(notes)
    }

    fn from_notes(notes: Vec<Note>) -> Self {
        let people: BTreeSet<String> = notes
            .iter()
            .flat_map(|note| note.people.iter().cloned())
            .collect();
        Self {
            notes,
            people: people.into_iter().collect(),
        }
    }

    /// The note to offer for `event`: the meeting note once the event has
    /// started and one exists, the prep note otherwise. `me` is the user's
    /// own name, which says nothing about which meeting it is.
    pub fn note_for(&self, event: &Event, now: NaiveDateTime, me: &str) -> Option<&Note> {
        let started = event.start <= now;
        let meeting = started
            .then(|| self.best(event, Kind::Meeting, me))
            .flatten();
        meeting.or_else(|| self.best(event, Kind::Prep, me))
    }

    fn best(&self, event: &Event, kind: Kind, me: &str) -> Option<&Note> {
        let mine = words(me);
        let title: Vec<String> = words(&event.title)
            .into_iter()
            .filter(|w| !mine.contains(w))
            .collect();
        let attendees: Vec<String> = event
            .attendees
            .iter()
            .filter(|a| !a.eq_ignore_ascii_case("you"))
            .flat_map(|a| words(a.split('@').next().unwrap_or(a)))
            .filter(|w| !mine.contains(w))
            .collect();

        self.notes
            .iter()
            .filter(|note| note.kind == kind && note.date == event.start.date())
            .map(|note| (note.score(event, &title, &attendees, &mine), note))
            .filter(|(score, _)| *score > 0)
            // The highest score; between equals, the note about fewer people
            // (a one-to-one over a group call), then the first by path.
            .min_by_key(|(score, note)| (std::cmp::Reverse(*score), note.people.len()))
            .map(|(_, note)| note)
    }

    /// `raw` as a name. An attendee the calendar has a name for is returned
    /// as is. An address is matched against the names on `with:` lines
    /// (`mkhan@` is Maya Khan); with no match the part before the `@` is
    /// all there is.
    pub fn display_name(&self, raw: &str) -> String {
        let Some((local, _domain)) = raw.split_once('@') else {
            return raw.to_string();
        };
        let key = letters(local);
        if key.is_empty() {
            return raw.to_string();
        }
        // Most exact form first, so `mkhan` is not taken for someone whose
        // first name is Mkhan.
        for form in 0..FORMS {
            let mut hits = self
                .people
                .iter()
                .filter(|name| address_forms(name).get(form).is_some_and(|f| *f == key));
            if let (Some(name), None) = (hits.next(), hits.next()) {
                return name.clone();
            }
        }
        local.to_string()
    }

    /// An event's attendees by name, `"you"` last.
    pub fn attendee_line(&self, event: &Event) -> Option<String> {
        if event.attendees.is_empty() {
            return None;
        }
        let mut names: Vec<String> = event
            .attendees
            .iter()
            .map(|a| self.display_name(a))
            .collect();
        crate::model::sort_attendees(&mut names);
        names.dedup();
        Some(names.join(", "))
    }
}

impl Note {
    fn score(&self, event: &Event, title: &[String], attendees: &[String], mine: &[String]) -> u32 {
        let mut score = 0;
        let start = event.start.time();
        if !event.all_day
            && self.times.iter().any(|t| {
                (i64::from(t.num_seconds_from_midnight())
                    - i64::from(start.num_seconds_from_midnight()))
                .abs()
                    <= TIME_SLACK_MINUTES * 60
            })
        {
            score += 3;
        }
        // A word of the file name in the title, or naming an attendee.
        for word in &self.name_words {
            if title.contains(word) || attendees.iter().any(|a| names_match(a, word)) {
                score += 2;
            }
        }
        // A person on the `with:` line who is in the title or an attendee.
        for person in &self.people {
            let parts: Vec<String> = words(person)
                .into_iter()
                .filter(|w| !mine.contains(w) && !self.name_words.contains(w))
                .collect();
            if parts
                .iter()
                .any(|p| title.contains(p) || attendees.iter().any(|a| names_match(a, p)))
            {
                score += 1;
            }
        }
        score
    }
}

/// Whether an attendee word and a name are the same person's: equal, or the
/// name inside an address's first part (`mkhan` holds `khan`).
fn names_match(attendee: &str, name: &str) -> bool {
    attendee == name || (name.len() >= 4 && attendee.contains(name))
}

/// How many address shapes [`address_forms`] gives.
const FORMS: usize = 5;

/// The first parts of an address a person called `name` is likely to have,
/// most exact first: `mayakhan`, `mkhan`, `mayak`, `maya`, `khan`.
fn address_forms(name: &str) -> Vec<String> {
    let parts: Vec<String> = name
        .split_whitespace()
        .map(letters)
        .filter(|p| !p.is_empty())
        .collect();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return Vec::new();
    };
    if parts.len() < 2 {
        // One name only: it can stand for an address that is just that name.
        // (An empty form matches no address.)
        return vec![String::new(), String::new(), String::new(), first.clone()];
    }
    let initial = |s: &str| s.chars().next().map(String::from).unwrap_or_default();
    vec![
        format!("{first}{last}"),
        format!("{}{last}", initial(first)),
        format!("{first}{}", initial(last)),
        first.clone(),
        last.clone(),
    ]
}

/// Lowercase letters and digits only: `Gian-Carlo` and `gian.carlo` agree.
fn letters(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// The words of `text` worth matching on: lowercase, three letters or more,
/// and not one of [`COMMON_WORDS`].
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|w| w.chars().count() >= 3 && !COMMON_WORDS.contains(&w.as_str()))
        .collect()
}

/// Markdown files under `dir`, hidden folders left out.
fn collect(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_FILES {
            return;
        }
        let path = entry.path();
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_none_or(|n| n.starts_with('.'));
        if hidden {
            continue;
        }
        if path.is_dir() {
            if depth < MAX_DEPTH {
                collect(&path, depth + 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "md") {
            out.push(path);
        }
    }
}

/// Read one note from its path and the start of its text. `None` for a file
/// with no date, or whose `type:` is something other than prep or meeting.
fn parse(path: &Path, head: &str) -> Option<Note> {
    let stem = path.file_stem()?.to_str()?;
    let name_date = stem.get(..10).and_then(date);

    let mut kind = None;
    let mut typed_otherwise = false;
    let mut front_date = None;
    let mut people = Vec::new();
    let mut times = Vec::new();
    let mut lines = head.lines();
    if lines.next().map(str::trim) == Some("---") {
        for line in lines.by_ref() {
            let line = line.trim();
            if line == "---" {
                break;
            }
            if let Some(value) = line.strip_prefix("type:") {
                match unquote(value).to_lowercase().as_str() {
                    "prep" => kind = Some(Kind::Prep),
                    "meeting" => kind = Some(Kind::Meeting),
                    _ => typed_otherwise = true,
                }
            } else if let Some(value) = line.strip_prefix("date:") {
                front_date = unquote(value).get(..10).and_then(date);
            } else if let Some(value) = line.strip_prefix("with:") {
                people = unquote(value)
                    .split(',')
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .collect();
            } else if let Some(clock) = recording_time(line) {
                times.push(clock);
            }
        }
    } else {
        lines = head.lines();
    }
    if typed_otherwise {
        return None;
    }
    // The first heading: "# Maya, Mon Dec 21, 10:30 PT, 30 min".
    if let Some(heading) = lines.find(|l| l.starts_with("# ")) {
        times.extend(heading_times(heading));
    }

    let date = front_date.or(name_date)?;
    let rest = if name_date.is_some() {
        &stem[10..]
    } else {
        stem
    };
    let ends_in_prep = rest.to_lowercase().trim_end().ends_with("prep");
    let kind = kind.unwrap_or(if ends_in_prep {
        Kind::Prep
    } else {
        Kind::Meeting
    });
    Some(Note {
        path: path.to_path_buf(),
        date,
        kind,
        name_words: words(rest),
        people,
        times,
    })
}

fn date(text: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(text, "%Y-%m-%d").ok()
}

fn unquote(value: &str) -> &str {
    value.trim().trim_matches(['"', '\''])
}

/// The time in a recording's file name on a `transcript:` line:
/// `"recordings/2026-12-18 0900 Alex - Maya.md"` is 9:00.
fn recording_time(line: &str) -> Option<NaiveTime> {
    let bytes = line.as_bytes();
    (0..bytes.len().saturating_sub(14)).find_map(|i| {
        let stamp = line.get(i..i + 15)?;
        date(stamp.get(..10)?)?;
        if stamp.as_bytes()[10] != b' ' {
            return None;
        }
        let clock = stamp.get(11..15)?;
        // "2026-12-18 09:00" is a date and time too, but not this shape.
        NaiveTime::parse_from_str(clock, "%H%M").ok()
    })
}

/// Every `H:MM` in a heading, read as morning and as afternoon when the hour
/// allows both: "10:30 PT" does not say which, and only one will be the
/// event's start.
fn heading_times(heading: &str) -> Vec<NaiveTime> {
    let mut out = Vec::new();
    for token in heading.split(|c: char| !(c.is_ascii_digit() || c == ':')) {
        let Some((h, m)) = token.split_once(':') else {
            continue;
        };
        // Two digits of minutes, so the "1:1" in a title is not a time.
        if m.len() != 2 {
            continue;
        }
        let (Ok(h), Ok(m)) = (h.parse::<u32>(), m.parse::<u32>()) else {
            continue;
        };
        out.extend(NaiveTime::from_hms_opt(h, m, 0));
        if (1..12).contains(&h) {
            out.extend(NaiveTime::from_hms_opt(h + 12, m, 0));
        }
    }
    out
}

/// The notes folder and the last read of it, shared between the thread that
/// reads and the view that draws.
pub struct Library {
    root: Option<PathBuf>,
    state: Mutex<State>,
}

struct State {
    index: Arc<Index>,
    read_at: Option<Instant>,
    reading: bool,
}

impl Library {
    /// `root` is the notes folder; `None` turns the feature off.
    pub fn new(root: Option<PathBuf>) -> Arc<Self> {
        let library = Arc::new(Self {
            root,
            state: Mutex::new(State {
                index: Arc::new(Index::default()),
                read_at: None,
                reading: false,
            }),
        });
        library.index(); // start the first read
        library
    }

    /// The last read of the folder. Starts another in the background when
    /// that one is getting old, so this never waits on the disk.
    pub fn index(self: &Arc<Self>) -> Arc<Index> {
        let Some(root) = self.root.clone() else {
            return Arc::new(Index::default());
        };
        let mut state = self.state.lock().expect("notes lock");
        let stale = state.read_at.is_none_or(|at| at.elapsed() > FRESH_FOR);
        if stale && !state.reading {
            state.reading = true;
            let library = self.clone();
            std::thread::spawn(move || {
                let index = Arc::new(Index::scan(&root));
                let mut state = library.state.lock().expect("notes lock");
                state.index = index;
                state.read_at = Some(Instant::now());
                state.reading = false;
            });
        }
        state.index.clone()
    }
}

/// Open a note: in Obsidian when the file is inside a vault, otherwise in
/// whatever opens Markdown on this Mac.
pub fn open(path: &Path) {
    let target = if in_obsidian_vault(path) {
        format!("obsidian://open?path={}", percent_encode(path))
    } else {
        path.to_string_lossy().into_owned()
    };
    // Best effort: a missing handler shows the system's own error.
    let _ = Command::new("/usr/bin/open").arg(target).spawn();
}

fn in_obsidian_vault(path: &Path) -> bool {
    path.ancestors()
        .skip(1)
        .any(|dir| dir.join(".obsidian").is_dir())
}

/// A path as one query value: everything but letters, digits and `-._~`
/// is escaped, slashes included.
fn percent_encode(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, d).unwrap()
    }

    fn event(title: &str, d: u32, h: u32, m: u32, attendees: &[&str]) -> Event {
        Event {
            id: title.into(),
            title: title.into(),
            start: day(d).and_hms_opt(h, m, 0).unwrap(),
            end: day(d).and_hms_opt(h + 1, m, 0).unwrap(),
            attendees: attendees.iter().map(|a| a.to_string()).collect(),
            ..Event::default()
        }
    }

    fn note(path: &str, head: &str) -> Note {
        parse(Path::new(path), head).expect("a dated note")
    }

    fn index() -> Index {
        Index::from_notes(vec![
            note(
                "/n/prep/2026-12-21-maya-prep.md",
                "---\ntype: prep\ndate: 2026-12-21\nwith: Maya Khan\n---\n# Maya, Mon Dec 21, 10:30 PT, 30 min\n",
            ),
            note(
                "/n/prep/2026-12-21-sam-prep.md",
                "---\ntype: prep\ndate: 2026-12-21\nwith: Sam Okafor\n---\n# Sam, Mon Dec 21, 11:30 PT\n",
            ),
            note(
                "/n/2026-12-15-sam-1-1.md",
                "---\ntype: meeting\ndate: 2026-12-15\nwith: Sam Okafor\ntranscript:\n  - \"rec/2026-12-15 1359 Alex - Sam.md\"\n---\n# Sam: the plan\n",
            ),
            note(
                "/n/2026-12-15-roadmap-alignment.md",
                "---\ntype: meeting\ndate: 2026-12-15\nwith: Kim, Sam Okafor\ntranscript:\n  - \"rec/2026-12-15 0759 Roadmap alignment.md\"\n---\n# Roadmap alignment\n",
            ),
        ])
    }

    fn name_of(note: Option<&Note>) -> Option<String> {
        note.map(|n| n.path.file_name().unwrap().to_string_lossy().into_owned())
    }

    #[test]
    fn a_note_is_read_from_its_name_and_front_matter() {
        let n = note(
            "/n/prep/2026-12-21-maya-prep.md",
            "---\ntype: prep\ndate: 2026-12-21\nwith: Maya Khan, Lee\n---\n# Maya, 10:30 PT\n",
        );
        assert_eq!(n.kind, Kind::Prep);
        assert_eq!(n.date, day(21));
        assert_eq!(n.people, ["Maya Khan", "Lee"]);
        assert_eq!(n.name_words, ["maya"]);
        assert!(n
            .times
            .contains(&NaiveTime::from_hms_opt(10, 30, 0).unwrap()));
        assert!(n
            .times
            .contains(&NaiveTime::from_hms_opt(22, 30, 0).unwrap()));
    }

    #[test]
    fn a_plain_dated_file_is_a_meeting_note_and_prep_is_told_by_name() {
        assert_eq!(
            note("/n/2026-12-21-design-review.md", "# Design").kind,
            Kind::Meeting
        );
        assert_eq!(note("/n/2026-12-21 Maya prep.md", "").kind, Kind::Prep);
    }

    #[test]
    fn undated_and_other_typed_files_are_not_notes() {
        assert_eq!(parse(Path::new("/n/roadmap.md"), "# Roadmap"), None);
        assert_eq!(
            parse(
                Path::new("/n/2026-12-21.md"),
                "---\ntype: daily\n---\n# Monday"
            ),
            None
        );
    }

    #[test]
    fn the_prep_note_is_found_by_who_the_meeting_is_with() {
        let index = index();
        let before = day(21).and_hms_opt(9, 0, 0).unwrap();
        let maya = event("Alex / Maya", 21, 10, 30, &["mkhan@example.com", "you"]);
        let sam = event("Alex / Sam", 21, 11, 30, &["sokafor@example.com", "you"]);
        assert_eq!(
            name_of(index.note_for(&maya, before, "Alex Rivera")).as_deref(),
            Some("2026-12-21-maya-prep.md")
        );
        assert_eq!(
            name_of(index.note_for(&sam, before, "Alex Rivera")).as_deref(),
            Some("2026-12-21-sam-prep.md")
        );
    }

    #[test]
    fn the_users_own_name_matches_nothing() {
        let index = Index::from_notes(vec![note(
            "/n/2026-12-21-alex-prep.md",
            "---\ntype: prep\nwith: Alex Rivera\n---\n",
        )]);
        let e = event("Alex / Maya", 21, 10, 30, &["you"]);
        let before = day(21).and_hms_opt(9, 0, 0).unwrap();
        assert_eq!(index.note_for(&e, before, "Alex Rivera"), None);
    }

    #[test]
    fn a_past_meeting_gets_its_meeting_note_and_the_right_one_of_two() {
        let index = index();
        let after = day(16).and_hms_opt(9, 0, 0).unwrap();
        let one_to_one = event("Alex / Sam", 15, 14, 0, &["sokafor@example.com", "you"]);
        let group = event(
            "Roadmap alignment",
            15,
            8,
            0,
            &["sokafor@example.com", "Kim", "you"],
        );
        assert_eq!(
            name_of(index.note_for(&one_to_one, after, "Alex")).as_deref(),
            Some("2026-12-15-sam-1-1.md")
        );
        assert_eq!(
            name_of(index.note_for(&group, after, "Alex")).as_deref(),
            Some("2026-12-15-roadmap-alignment.md")
        );
    }

    #[test]
    fn a_meeting_note_is_not_offered_before_the_meeting_starts() {
        let index = index();
        let e = event("Alex / Sam", 15, 14, 0, &["you"]);
        let before = day(15).and_hms_opt(9, 0, 0).unwrap();
        assert_eq!(index.note_for(&e, before, "Alex"), None);
    }

    #[test]
    fn an_unrelated_event_on_the_same_day_gets_no_note() {
        let index = index();
        let e = event("Dentist", 21, 15, 0, &[]);
        let before = day(21).and_hms_opt(9, 0, 0).unwrap();
        assert_eq!(index.note_for(&e, before, "Alex"), None);
    }

    #[test]
    fn an_address_is_shown_as_the_name_from_a_with_line() {
        let index = index();
        assert_eq!(index.display_name("mkhan@example.com"), "Maya Khan");
        assert_eq!(index.display_name("sam.okafor@example.com"), "Sam Okafor");
        assert_eq!(index.display_name("kim@example.com"), "Kim");
        // No one by that address: the part before the @.
        assert_eq!(index.display_name("zed@example.com"), "zed");
        // The calendar already had a name.
        assert_eq!(index.display_name("Priya"), "Priya");
    }

    #[test]
    fn a_first_name_shared_by_two_people_is_not_guessed() {
        let index = Index::from_notes(vec![
            note("/n/2026-12-01-a.md", "---\nwith: Sam Okafor\n---\n"),
            note("/n/2026-12-02-b.md", "---\nwith: Sam Lindqvist\n---\n"),
        ]);
        assert_eq!(index.display_name("sam@example.com"), "sam");
        assert_eq!(
            index.display_name("slindqvist@example.com"),
            "Sam Lindqvist"
        );
    }

    #[test]
    fn attendees_are_listed_by_name_with_you_last() {
        let index = index();
        let e = event(
            "Roadmap alignment",
            15,
            8,
            0,
            &["sokafor@example.com", "you", "Kim"],
        );
        assert_eq!(
            index.attendee_line(&e).as_deref(),
            Some("Kim, Sam Okafor, you")
        );
        assert_eq!(index.attendee_line(&Event::default()), None);
    }

    #[test]
    fn a_recording_name_gives_its_time() {
        assert_eq!(
            recording_time("  - \"rec/2026-12-18 0900 Alex - Maya.md\""),
            NaiveTime::from_hms_opt(9, 0, 0)
        );
        assert_eq!(recording_time("updated: 2026-12-18"), None);
    }

    #[test]
    fn a_path_is_escaped_for_an_obsidian_link() {
        assert_eq!(
            percent_encode(Path::new("/n/my notes/a&b.md")),
            "%2Fn%2Fmy%20notes%2Fa%26b.md"
        );
    }
}
