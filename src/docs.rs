//! The Google Docs opened most recently, read from Firefox's history.
//!
//! The source is the `places.sqlite` of whichever Firefox profile was used
//! last. It is on this machine already, so there is no Google sign-in and
//! nothing leaves the Mac; the price is that only documents opened in Firefox
//! on this Mac are known. Other browsers are not read.
//!
//! Firefox keeps the file open and its newest visits live in the write-ahead
//! log beside it, so the pair is copied to a temporary folder (a clone on
//! APFS, which costs nothing) and the copy is queried with the system's
//! `sqlite3`. Running the command keeps SQLite out of the build, the same
//! trade `battery.rs` makes with `pmset`.
//!
//! History only records a page being loaded. Going back to a document in a
//! tab that is already open loads nothing, so the tabs Firefox has open are
//! read as well, from the session file it rewrites every few seconds, and a
//! document counts as opened when its tab was last looked at.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use serde_json::Value;

/// Rows are separated by ASCII record separators and fields by unit
/// separators, neither of which can appear in a title or a URL.
const FIELD: char = '\u{1f}';
const ROW: char = '\u{1e}';

/// Enough rows to find the wanted number of distinct documents even when one
/// document fills the top of the history under many URLs (one per tab,
/// heading and comment).
const SCAN: usize = 400;

/// How many documents are kept from the history before the open tabs are
/// merged in and the list is cut to what was asked for.
const HISTORY_KEPT: usize = 40;

/// The largest session Firefox could plausibly write; anything claiming to
/// be bigger is not unpacked.
const SESSION_MAX: usize = 256 * 1024 * 1024;

const QUERY: &str = "SELECT url, title, last_visit_date FROM moz_places \
    WHERE url LIKE 'https://docs.google.com/%/d/%' \
    AND title IS NOT NULL AND last_visit_date IS NOT NULL \
    ORDER BY last_visit_date DESC LIMIT 400";

/// Which editor a document belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Document,
    Sheet,
    Slides,
    Form,
}

impl Kind {
    fn from_path(segment: &str) -> Option<Self> {
        match segment {
            "document" => Some(Kind::Document),
            "spreadsheets" => Some(Kind::Sheet),
            "presentation" => Some(Kind::Slides),
            "forms" => Some(Kind::Form),
            _ => None,
        }
    }

    fn path(self) -> &'static str {
        match self {
            Kind::Document => "document",
            Kind::Sheet => "spreadsheets",
            Kind::Slides => "presentation",
            Kind::Form => "forms",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doc {
    /// The document's name, without the " - Google Docs" the tab title ends in.
    pub title: String,
    pub kind: Kind,
    /// The document's id, the part of the URL that does not change.
    pub id: String,
    /// The address last visited, which keeps the tab that was open.
    pub url: String,
    /// When it was last opened, in local time.
    pub visited: NaiveDateTime,
}

impl Doc {
    /// The address a click opens: the last one visited, minus its fragment.
    ///
    /// `marker`, when set, is added as the fragment. A browser that knows the
    /// marker can switch to the tab that already shows this document instead
    /// of opening a second one; any other browser ignores it, and so does
    /// Google Docs.
    pub fn open_url(&self, marker: Option<&str>) -> String {
        let base = self.url.split('#').next().unwrap_or(&self.url);
        match marker.map(str::trim).filter(|m| !m.is_empty()) {
            Some(marker) => format!("{base}#{marker}"),
            None => base.to_string(),
        }
    }
}

/// The `limit` documents opened most recently, newest first. Empty when there
/// is no Firefox history on this Mac or it cannot be read.
pub fn recent(limit: usize) -> Vec<Doc> {
    let Some(file) = history_file() else {
        return Vec::new();
    };
    let visited = query(&file)
        .map(|rows| parse_rows(&rows, HISTORY_KEPT))
        .unwrap_or_default();
    let open = session_file(&file)
        .and_then(|session| std::fs::read(session).ok())
        .map(|bytes| open_tabs(&bytes))
        .unwrap_or_default();
    merge(visited, open, limit)
}

/// When the history or the open tabs last changed, so a caller can skip a
/// read that would return what it already has. `None` when there is no
/// history file.
pub fn stamp() -> Option<SystemTime> {
    let file = history_file()?;
    let history = modified(&file)?;
    let session = session_file(&file)
        .and_then(|session| std::fs::metadata(session).ok())
        .and_then(|meta| meta.modified().ok());
    Some(session.map_or(history, |session| session.max(history)))
}

/// Where the menu's last row goes.
pub const DRIVE_URL: &str = "https://drive.google.com/";

/// Open an address in the default browser.
pub fn open(url: &str) {
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}

/// Fixed rows for `DAYBAR_STUB` runs.
pub fn stub(today: NaiveDate) -> Vec<Doc> {
    let doc = |title: &str, kind: Kind, id: &str, days_ago: i64| Doc {
        title: title.to_string(),
        kind,
        id: id.to_string(),
        url: format!("https://docs.google.com/{}/d/{id}/edit", kind.path()),
        visited: (today - chrono::Duration::days(days_ago))
            .and_hms_opt(9, 30, 0)
            .expect("a valid time"),
    };
    vec![
        doc("Launch plan", Kind::Document, "stub-1", 0),
        doc("Budget 2027", Kind::Sheet, "stub-2", 1),
        doc("All-hands deck", Kind::Slides, "stub-3", 3),
        doc("Offsite sign-up", Kind::Form, "stub-4", 12),
    ]
}

/// `"Today"`, a weekday for the six days before, a date beyond that.
pub fn day_label(visited: NaiveDate, today: NaiveDate) -> String {
    match (today - visited).num_days() {
        i64::MIN..=0 => "Today".to_string(),
        1..=6 => visited.format("%a").to_string(),
        _ => visited.format("%b %-d").to_string(),
    }
}

/// The history file of the Firefox profile used most recently.
fn history_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let profiles = Path::new(&home).join("Library/Application Support/Firefox/Profiles");
    std::fs::read_dir(profiles)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("places.sqlite"))
        .filter_map(|file| modified(&file).map(|at| (at, file)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, file)| file)
}

/// The later of the file's and its write-ahead log's modification times.
fn modified(file: &Path) -> Option<SystemTime> {
    let own = std::fs::metadata(file).and_then(|m| m.modified()).ok()?;
    let wal = std::fs::metadata(wal_of(file))
        .and_then(|m| m.modified())
        .ok();
    Some(wal.map_or(own, |wal| wal.max(own)))
}

fn wal_of(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

/// The file holding the open tabs of the profile `history` belongs to: the
/// one Firefox keeps rewriting while it runs, else the one it leaves behind
/// when it quits.
fn session_file(history: &Path) -> Option<PathBuf> {
    let profile = history.parent()?;
    [
        "sessionstore-backups/recovery.jsonlz4",
        "sessionstore.jsonlz4",
    ]
    .iter()
    .map(|name| profile.join(name))
    .find(|file| file.is_file())
}

/// The documents in open tabs, from the bytes of a session file. Empty when
/// the file is not one.
pub fn open_tabs(file: &[u8]) -> Vec<Doc> {
    unpack(file)
        .and_then(|json| serde_json::from_slice::<Value>(&json).ok())
        .map(|session| tabs_in(&session))
        .unwrap_or_default()
}

/// Unpack Firefox's `mozLz40` file: eight bytes of magic, the unpacked size,
/// then one LZ4 block. `None` for anything else, or a block that is damaged.
pub fn unpack(file: &[u8]) -> Option<Vec<u8>> {
    let body = file.strip_prefix(b"mozLz40\0")?;
    let size = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    if size > SESSION_MAX {
        return None;
    }
    let block = &body[4..];
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut at = 0;
    // A length of 15 in the token means more length bytes follow, each added
    // on, until one is not 255.
    let extend = |mut length: usize, at: &mut usize| -> Option<usize> {
        if length == 15 {
            loop {
                let more = *block.get(*at)?;
                *at += 1;
                length += more as usize;
                if more != 255 {
                    break;
                }
            }
        }
        Some(length)
    };
    while at < block.len() {
        let token = block[at];
        at += 1;
        // Bytes to copy from the block as they are.
        let literals = extend((token >> 4) as usize, &mut at)?;
        out.extend_from_slice(block.get(at..at.checked_add(literals)?)?);
        at += literals;
        if at >= block.len() {
            break; // the last run has no match after it
        }
        // Then bytes to repeat from `offset` back in what is already out.
        let offset = u16::from_le_bytes([*block.get(at)?, *block.get(at + 1)?]) as usize;
        at += 2;
        let length = extend((token & 15) as usize, &mut at)? + 4;
        if offset == 0 || offset > out.len() || out.len() + length > SESSION_MAX {
            return None;
        }
        let from = out.len() - offset;
        // One byte at a time: the run may overlap what it is writing.
        for step in 0..length {
            out.push(out[from + step]);
        }
    }
    Some(out)
}

/// The documents showing in the tabs of a session, each dated by when its
/// tab was last looked at.
pub fn tabs_in(session: &Value) -> Vec<Doc> {
    let windows = session.get("windows").and_then(Value::as_array);
    let mut docs = Vec::new();
    for tab in windows
        .into_iter()
        .flatten()
        .filter_map(|window| window.get("tabs")?.as_array())
        .flatten()
    {
        // A tab keeps its back and forward pages; `index` counts from one.
        let Some(entries) = tab.get("entries").and_then(Value::as_array) else {
            continue;
        };
        let index = tab
            .get("index")
            .and_then(Value::as_u64)
            .map_or(entries.len(), |i| i as usize)
            .clamp(1, entries.len().max(1));
        let Some(page) = entries.get(index - 1) else {
            continue;
        };
        let (Some(url), Some(raw_title), Some(looked_at)) = (
            page.get("url").and_then(Value::as_str),
            page.get("title").and_then(Value::as_str),
            tab.get("lastAccessed").and_then(Value::as_i64),
        ) else {
            continue;
        };
        let (Some((kind, id)), Some(title), Some(visited)) = (
            doc_key(url),
            clean_title(raw_title),
            Local.timestamp_millis_opt(looked_at).single(),
        ) else {
            continue;
        };
        docs.push(Doc {
            title,
            kind,
            id: id.to_string(),
            url: url.to_string(),
            visited: visited.naive_local(),
        });
    }
    docs
}

/// The history's documents and the open tabs' as one list, newest first and
/// cut to `limit`: one row per document, dated by whichever is later.
pub fn merge(mut docs: Vec<Doc>, tabs: Vec<Doc>, limit: usize) -> Vec<Doc> {
    for tab in tabs {
        match docs
            .iter_mut()
            .find(|doc| doc.kind == tab.kind && doc.id == tab.id)
        {
            Some(known) if tab.visited > known.visited => *known = tab,
            Some(_) => {}
            None => docs.push(tab),
        }
    }
    docs.sort_by_key(|doc| std::cmp::Reverse(doc.visited));
    docs.truncate(limit);
    docs
}

/// Copy the history and query the copy. `None` on any failure.
fn query(file: &Path) -> Option<String> {
    let dir = std::env::temp_dir().join(format!("daybar-history-{}", std::process::id()));
    std::fs::create_dir_all(&dir).ok()?;
    let copy = dir.join("places.sqlite");
    let result = (|| {
        std::fs::copy(file, &copy).ok()?;
        // No log means every visit is already in the main file.
        let _ = std::fs::copy(wal_of(file), wal_of(&copy));
        let out = Command::new("/usr/bin/sqlite3")
            .arg("-separator")
            .arg(FIELD.to_string())
            .arg("-newline")
            .arg(ROW.to_string())
            .arg(&copy)
            .arg(QUERY)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Turn the query's output into documents: one per document id, the most
/// recent visit winning, pages that are not a document dropped.
pub fn parse_rows(output: &str, limit: usize) -> Vec<Doc> {
    let mut docs: Vec<Doc> = Vec::new();
    for row in output.split(ROW).take(SCAN) {
        if docs.len() >= limit {
            break;
        }
        let mut fields = row.trim_matches('\n').split(FIELD);
        let (Some(url), Some(raw_title), Some(visited)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let Some((kind, id)) = doc_key(url) else {
            continue;
        };
        let Some(title) = clean_title(raw_title) else {
            continue;
        };
        if docs.iter().any(|d| d.kind == kind && d.id == id) {
            continue;
        }
        let Some(visited) = visited
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(|micros| Local.timestamp_micros(micros).single())
        else {
            continue;
        };
        docs.push(Doc {
            title,
            kind,
            id: id.to_string(),
            url: url.to_string(),
            visited: visited.naive_local(),
        });
    }
    docs
}

/// The editor and document id in a Google Docs address, whichever account
/// prefix (`/u/1/`) or domain prefix (`/a/example.com/`) it carries. `None`
/// for anything that is not a document: the home screen, a download link, a
/// published form.
pub fn doc_key(url: &str) -> Option<(Kind, &str)> {
    let path = url.strip_prefix("https://docs.google.com/")?;
    let path = path.split(['?', '#']).next()?;
    let mut segments = path.split('/').peekable();
    if segments.peek() == Some(&"a") {
        segments.next();
        segments.next();
    }
    let kind = Kind::from_path(segments.next()?)?;
    if segments.peek() == Some(&"u") {
        segments.next();
        segments.next();
    }
    if segments.next()? != "d" {
        return None;
    }
    let id = segments.next()?;
    // "/d/e/<id>" is a published copy, a different page from the document.
    if id.is_empty() || id == "e" {
        return None;
    }
    // "/export", "/copy" and the like are actions on a document, not a visit.
    match segments.next() {
        None | Some("" | "edit" | "view" | "preview" | "viewform") => Some((kind, id)),
        Some(_) => None,
    }
}

/// A tab title without the product suffix. `None` when what is left is not a
/// document name: the suffix alone is what a tab shows while it loads.
pub fn clean_title(raw: &str) -> Option<String> {
    // Trailing space only: the suffix starts with one.
    let mut title = raw.trim_end();
    for suffix in [
        " - Google Docs",
        " - Google Sheets",
        " - Google Slides",
        " - Google Forms",
    ] {
        if let Some(stripped) = title.strip_suffix(suffix) {
            title = stripped;
            break;
        }
    }
    let title = title.trim();
    let placeholder = matches!(
        title,
        "" | "Google Docs" | "Google Sheets" | "Google Slides" | "Google Forms"
    );
    (!placeholder).then(|| title.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[(&str, &str, i64)]) -> String {
        lines
            .iter()
            .map(|(url, title, at)| format!("{url}{FIELD}{title}{FIELD}{at}{ROW}"))
            .collect()
    }

    // 2026-12-19 12:00:00 UTC, in microseconds.
    const NOON: i64 = 1_797_681_600_000_000;

    #[test]
    fn one_row_per_document_newest_first() {
        let out = rows(&[
            (
                "https://docs.google.com/document/d/AAA/edit?tab=t.0#heading=h.1",
                "MCP Roadmap - Google Docs",
                NOON,
            ),
            (
                "https://docs.google.com/document/u/0/d/AAA/edit",
                "MCP Roadmap - Google Docs",
                NOON - 5,
            ),
            (
                "https://docs.google.com/spreadsheets/d/BBB/edit#gid=0",
                "Budget - Google Sheets",
                NOON - 10,
            ),
            (
                "https://docs.google.com/document/d/CCC/edit",
                "Google Docs",
                NOON - 20,
            ),
            (
                "https://docs.google.com/document/d/DDD/export?format=pdf",
                "Notes - Google Docs",
                NOON - 30,
            ),
            (
                "https://docs.google.com/forms/d/EEE/edit",
                "Setup feedback - Google Forms",
                NOON - 40,
            ),
        ]);
        let docs = parse_rows(&out, 8);
        let titles: Vec<&str> = docs.iter().map(|d| d.title.as_str()).collect();
        assert_eq!(titles, ["MCP Roadmap", "Budget", "Setup feedback"]);
        assert_eq!(docs[0].kind, Kind::Document);
        assert_eq!(docs[0].id, "AAA");
        // The newest address wins, so the tab last open comes back.
        assert!(docs[0].url.contains("tab=t.0"));
        assert_eq!(docs[1].kind, Kind::Sheet);
        assert_eq!(docs[2].kind, Kind::Form);
    }

    #[test]
    fn the_limit_counts_documents_not_rows() {
        let out = rows(&[
            (
                "https://docs.google.com/document/d/AAA/edit",
                "One - Google Docs",
                NOON,
            ),
            (
                "https://docs.google.com/document/d/AAA/edit?tab=t.1",
                "One - Google Docs",
                NOON - 1,
            ),
            (
                "https://docs.google.com/document/d/BBB/edit",
                "Two - Google Docs",
                NOON - 2,
            ),
            (
                "https://docs.google.com/document/d/CCC/edit",
                "Three - Google Docs",
                NOON - 3,
            ),
        ]);
        assert_eq!(parse_rows(&out, 2).len(), 2);
        assert!(parse_rows("", 8).is_empty());
        assert!(parse_rows("not a row", 8).is_empty());
    }

    #[test]
    fn the_document_id_is_found_under_any_prefix() {
        assert_eq!(
            doc_key("https://docs.google.com/document/d/AAA/edit?tab=t.0"),
            Some((Kind::Document, "AAA"))
        );
        assert_eq!(
            doc_key("https://docs.google.com/document/u/1/d/AAA/edit"),
            Some((Kind::Document, "AAA"))
        );
        assert_eq!(
            doc_key("https://docs.google.com/a/example.com/presentation/d/BBB/"),
            Some((Kind::Slides, "BBB"))
        );
        assert_eq!(
            doc_key("https://docs.google.com/spreadsheets/d/CCC"),
            Some((Kind::Sheet, "CCC"))
        );
        assert_eq!(doc_key("https://docs.google.com/document/u/0/"), None);
        assert_eq!(
            doc_key("https://docs.google.com/forms/d/e/LONG/viewform"),
            None
        );
        assert_eq!(doc_key("https://docs.google.com/document/d/AAA/copy"), None);
        assert_eq!(doc_key("https://drive.google.com/file/d/AAA/view"), None);
    }

    #[test]
    fn a_click_opens_the_last_address_without_its_fragment() {
        let doc = &parse_rows(
            &rows(&[(
                "https://docs.google.com/document/d/AAA/edit?tab=t.0#heading=h.1",
                "One - Google Docs",
                NOON,
            )]),
            1,
        )[0];
        assert_eq!(
            doc.open_url(None),
            "https://docs.google.com/document/d/AAA/edit?tab=t.0"
        );
        assert_eq!(
            doc.open_url(Some("daybar-doc")),
            "https://docs.google.com/document/d/AAA/edit?tab=t.0#daybar-doc"
        );
        assert_eq!(doc.open_url(Some("  ")), doc.open_url(None));
    }

    #[test]
    fn titles_lose_the_product_suffix() {
        assert_eq!(
            clean_title("Alex / Sam - Google Docs").as_deref(),
            Some("Alex / Sam")
        );
        assert_eq!(
            clean_title("Plan - draft - Google Sheets").as_deref(),
            Some("Plan - draft")
        );
        assert_eq!(clean_title("No suffix").as_deref(), Some("No suffix"));
        assert_eq!(clean_title("Google Docs"), None);
        assert_eq!(clean_title(" - Google Docs"), None);
        assert_eq!(clean_title("  "), None);
    }

    #[test]
    fn days_read_as_today_a_weekday_then_a_date() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let ago = |days| today - chrono::Duration::days(days);
        assert_eq!(day_label(today, today), "Today");
        assert_eq!(day_label(ago(2), today), "Sat");
        assert_eq!(day_label(ago(6), today), "Tue");
        assert_eq!(day_label(ago(7), today), "Dec 14");
        assert_eq!(day_label(ago(20), today), "Dec 1");
    }

    #[test]
    fn the_stub_covers_every_kind() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();
        let docs = stub(today);
        for kind in [Kind::Document, Kind::Sheet, Kind::Slides, Kind::Form] {
            assert!(docs.iter().any(|d| d.kind == kind));
        }
        assert!(docs
            .iter()
            .all(|d| doc_key(&d.url) == Some((d.kind, d.id.as_str()))));
    }

    /// A session file around `block`, which unpacks to `size` bytes.
    fn packed(size: u32, block: &[u8]) -> Vec<u8> {
        let mut file = b"mozLz40\0".to_vec();
        file.extend_from_slice(&size.to_le_bytes());
        file.extend_from_slice(block);
        file
    }

    #[test]
    fn a_session_file_unpacks() {
        // Five bytes as they are.
        assert_eq!(unpack(&packed(5, b"\x50hello")), Some(b"hello".to_vec()));
        // "abc", then six more bytes repeated from three back, then "!".
        assert_eq!(
            unpack(&packed(10, b"\x32abc\x03\x00\x10!")),
            Some(b"abcabcabc!".to_vec())
        );
        // A long run: 15 in the token, the rest in the next byte.
        let mut block = vec![0xf0, 5];
        block.extend_from_slice(&[b'x'; 20]);
        assert_eq!(unpack(&packed(20, &block)), Some(vec![b'x'; 20]));
    }

    #[test]
    fn a_damaged_or_foreign_file_does_not_unpack() {
        assert_eq!(unpack(b"{\"windows\":[]}"), None);
        assert_eq!(unpack(b"mozLz40\0"), None);
        // Says five bytes follow, has two.
        assert_eq!(unpack(&packed(5, b"\x50he")), None);
        // Repeats from further back than anything written.
        assert_eq!(unpack(&packed(9, b"\x32abc\x09\x00")), None);
        assert!(open_tabs(b"not a session").is_empty());
    }

    // 2026-12-19 12:00:00 UTC, in milliseconds, as a session file has it.
    const NOON_MS: i64 = NOON / 1000;

    fn session() -> Value {
        serde_json::json!({ "windows": [
            { "tabs": [
                // Went to the document, then on to another page: not showing it.
                { "lastAccessed": NOON_MS + 9_000, "index": 2, "entries": [
                    { "url": "https://docs.google.com/document/d/AAA/edit", "title": "Launch plan - Google Docs" },
                    { "url": "https://example.com/", "title": "Example" } ] },
                { "lastAccessed": NOON_MS + 5_000, "index": 1, "entries": [
                    { "url": "https://docs.google.com/spreadsheets/d/BBB/edit#gid=0", "title": "Budget - Google Sheets" } ] },
                { "lastAccessed": NOON_MS + 1_000, "entries": [
                    { "url": "https://example.com/", "title": "Example" },
                    { "url": "https://docs.google.com/document/d/CCC/edit", "title": "Notes - Google Docs" } ] },
                { "entries": [] },
                { "lastAccessed": NOON_MS, "entries": [ { "url": "about:blank" } ] } ] },
            { "tabs": [
                { "lastAccessed": NOON_MS + 7_000, "index": 1, "entries": [
                    { "url": "https://docs.google.com/document/d/CCC/edit?tab=t.0", "title": "Notes - Google Docs" } ] } ] }
        ] })
    }

    #[test]
    fn open_tabs_give_the_document_each_is_showing() {
        let tabs = tabs_in(&session());
        let found: Vec<(&str, &str)> = tabs
            .iter()
            .map(|d| (d.id.as_str(), d.title.as_str()))
            .collect();
        assert_eq!(
            found,
            [("BBB", "Budget"), ("CCC", "Notes"), ("CCC", "Notes")]
        );
        assert_eq!(tabs[0].kind, Kind::Sheet);
        assert!(tabs_in(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn a_tab_looked_at_after_the_last_visit_moves_its_document_up() {
        let history = parse_rows(
            &rows(&[
                (
                    "https://docs.google.com/document/d/AAA/edit",
                    "Launch plan - Google Docs",
                    NOON + 3_000_000,
                ),
                (
                    "https://docs.google.com/document/d/CCC/edit",
                    "Notes - Google Docs",
                    NOON - 86_400_000_000,
                ),
            ]),
            10,
        );
        let merged = merge(history, tabs_in(&session()), 10);
        let order: Vec<&str> = merged.iter().map(|d| d.id.as_str()).collect();
        // CCC was visited yesterday but its tab was looked at seven seconds
        // past noon; BBB is only in a tab.
        assert_eq!(order, ["CCC", "BBB", "AAA"]);
        // The later of the two CCC tabs wins, address and all.
        assert!(merged[0].url.ends_with("?tab=t.0"));
        assert_eq!(merge(merged.clone(), Vec::new(), 2).len(), 2);
    }

    #[test]
    fn a_visit_after_the_tab_was_looked_at_keeps_its_own_time() {
        let history = parse_rows(
            &rows(&[(
                "https://docs.google.com/document/d/CCC/edit",
                "Notes - Google Docs",
                NOON + 60_000_000,
            )]),
            10,
        );
        let visited = history[0].visited;
        let merged = merge(history, tabs_in(&session()), 10);
        assert_eq!(merged[0].id, "CCC");
        assert_eq!(merged[0].visited, visited);
    }
}
