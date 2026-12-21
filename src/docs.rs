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

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};

/// Rows are separated by ASCII record separators and fields by unit
/// separators, neither of which can appear in a title or a URL.
const FIELD: char = '\u{1f}';
const ROW: char = '\u{1e}';

/// Enough rows to find the wanted number of distinct documents even when one
/// document fills the top of the history under many URLs (one per tab,
/// heading and comment).
const SCAN: usize = 400;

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
    history_file()
        .and_then(|file| query(&file))
        .map(|rows| parse_rows(&rows, limit))
        .unwrap_or_default()
}

/// When the history last changed, so a caller can skip a read that would
/// return what it already has. `None` when there is no history file.
pub fn stamp() -> Option<SystemTime> {
    history_file().and_then(|file| modified(&file))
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
}
