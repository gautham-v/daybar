//! World clocks: the list of cities, what time it is in each, and the catalog
//! of city names a person can type.
//!
//! Everything here is pure: no AppKit, no gpui, no disk. The list is loaded
//! and saved by `prefs.rs`, and drawn by `ui/clocks_popover.rs`.
//!
//! "Home" is the Mac's own time zone. Every other city is described relative
//! to it ("Tomorrow · +8 hrs"), and the working-hours bars are laid out on
//! home's day, so one glance down the column shows where days overlap.

use std::sync::OnceLock;

use chrono::{DateTime, Duration, NaiveDateTime, NaiveTime, Timelike, Utc};
use chrono_tz::Tz;

/// Minutes in a day; the scrubber runs from 0 to this, inclusive.
pub const DAY_MINUTES: u32 = 24 * 60;
/// The scrubber moves in steps of this many minutes.
pub const SCRUB_STEP: u32 = 15;
/// Working hours in each city, as local minutes of the day: 9 AM to 6 PM.
pub const WORK_START: u32 = 9 * 60;
pub const WORK_END: u32 = 18 * 60;
/// Outside these local hours a city is asleep: 11 PM to 7 AM.
const AWAKE_START: u32 = 7 * 60;
const AWAKE_END: u32 = 23 * 60;

/// A named place and its time zone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct City {
    pub name: String,
    pub tz: Tz,
}

impl City {
    pub fn new(name: impl Into<String>, tz: Tz) -> Self {
        Self {
            name: name.into(),
            tz,
        }
    }

    /// `"London|Europe/London"`, the form the list is saved in.
    pub fn to_line(&self) -> String {
        format!("{}|{}", self.name, self.tz.name())
    }

    /// The inverse of [`City::to_line`]. `None` for anything malformed or for
    /// a zone this build does not know, so a bad saved entry is dropped rather
    /// than shown with the wrong time.
    pub fn parse(line: &str) -> Option<Self> {
        let (name, zone) = line.split_once('|')?;
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        Some(Self::new(name, zone.trim().parse().ok()?))
    }
}

/// The Mac's own time zone, or UTC when the system will not say.
pub fn system_zone() -> Tz {
    iana_time_zone::get_timezone()
        .ok()
        .and_then(|name| name.parse().ok())
        .unwrap_or(Tz::UTC)
}

/// The city part of a zone name: `America/Los_Angeles` is "Los Angeles".
pub fn zone_city(tz: Tz) -> String {
    let name = tz.name();
    name.rsplit('/').next().unwrap_or(name).replace('_', " ")
}

/// Home plus the cities the user added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cities {
    pub home: City,
    pub others: Vec<City>,
}

/// What [`Cities::add`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Added {
    /// A new row.
    Added,
    /// The city shares home's zone, so it became home's name instead of a
    /// second row that would always show the same time.
    RenamedHome,
    /// Already in the list.
    Duplicate,
}

impl Cities {
    /// Just home, named after its zone.
    pub fn home_only(tz: Tz) -> Self {
        Self {
            home: City::new(zone_city(tz), tz),
            others: Vec::new(),
        }
    }

    /// Rebuild the list from what was saved.
    ///
    /// `home` is the saved home line; its name is only kept while the Mac is
    /// still in that zone, so "Seattle" does not follow the laptop to London.
    pub fn from_saved(system: Tz, home: Option<&str>, others: &[String]) -> Self {
        let mut cities = Self::home_only(system);
        if let Some(saved) = home.and_then(City::parse) {
            if saved.tz == system {
                cities.home.name = saved.name;
            }
        }
        for city in others.iter().filter_map(|line| City::parse(line)) {
            if !cities.contains(&city.name) {
                cities.others.push(city);
            }
        }
        cities
    }

    /// A fixed list for `DAYBAR_STUB` runs and the preview.
    pub fn stub() -> Self {
        Self {
            home: City::new("Seattle", Tz::America__Los_Angeles),
            others: vec![
                City::new("London", Tz::Europe__London),
                City::new("Paris", Tz::Europe__Paris),
                City::new("Perth", Tz::Australia__Perth),
            ],
        }
    }

    fn contains(&self, name: &str) -> bool {
        self.home.name.eq_ignore_ascii_case(name)
            || self
                .others
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(name))
    }

    /// Every name in the list, home included.
    pub fn names(&self) -> Vec<&str> {
        std::iter::once(self.home.name.as_str())
            .chain(self.others.iter().map(|c| c.name.as_str()))
            .collect()
    }

    pub fn add(&mut self, city: City) -> Added {
        if self.contains(&city.name) {
            Added::Duplicate
        } else if city.tz == self.home.tz {
            self.home.name = city.name;
            Added::RenamedHome
        } else {
            self.others.push(city);
            Added::Added
        }
    }

    /// Remove a city by name. Home cannot be removed.
    pub fn remove(&mut self, name: &str) {
        self.others.retain(|c| c.name != name);
    }
}

/// How reachable someone in a city is right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// 9 AM to 6 PM there.
    Work,
    /// Up, but outside working hours.
    Awake,
    /// 11 PM to 7 AM there.
    Asleep,
}

fn phase_at(time: NaiveTime) -> Phase {
    let minute = time.hour() * 60 + time.minute();
    if (WORK_START..WORK_END).contains(&minute) {
        Phase::Work
    } else if (AWAKE_START..AWAKE_END).contains(&minute) {
        Phase::Awake
    } else {
        Phase::Asleep
    }
}

/// One row of the panel: a city at one instant.
#[derive(Debug, Clone, PartialEq)]
pub struct CityTime {
    pub name: String,
    pub is_home: bool,
    /// The wall-clock date and time there.
    pub local: NaiveDateTime,
    /// How far ahead of home the wall clock is, in minutes (negative: behind).
    pub offset_minutes: i64,
    /// Calendar days ahead of home: 1 is "Tomorrow", -1 "Yesterday".
    pub day_delta: i64,
    pub phase: Phase,
}

/// Every city at `at`, ordered west to east by offset from home. Home comes
/// first among cities that share its offset.
pub fn times(cities: &Cities, at: DateTime<Utc>) -> Vec<CityTime> {
    let home_local = at.with_timezone(&cities.home.tz).naive_local();
    let row = |city: &City, is_home: bool| {
        let local = at.with_timezone(&city.tz).naive_local();
        CityTime {
            name: city.name.clone(),
            is_home,
            local,
            offset_minutes: (local - home_local).num_minutes(),
            day_delta: (local.date() - home_local.date()).num_days(),
            phase: phase_at(local.time()),
        }
    };
    let mut rows: Vec<CityTime> = std::iter::once(row(&cities.home, true))
        .chain(cities.others.iter().map(|c| row(c, false)))
        .collect();
    // Stable, so home stays ahead of anything else at +0.
    rows.sort_by_key(|r| r.offset_minutes);
    rows
}

/// Home's minute of the day at `at`.
pub fn home_minute(cities: &Cities, at: DateTime<Utc>) -> u32 {
    let local = at.with_timezone(&cities.home.tz).time();
    local.hour() * 60 + local.minute()
}

/// The instant at which home's clock reads `minute` of today, given that it is
/// `now`. Whole minutes only, so the times shown land on the scrubber's steps.
pub fn scrubbed(cities: &Cities, now: DateTime<Utc>, minute: u32) -> DateTime<Utc> {
    let live = home_minute(cities, now) as i64;
    now + Duration::minutes(minute.min(DAY_MINUTES) as i64 - live)
}

/// Snap a fraction of the day (0.0 at midnight, 1.0 at the next) to a step.
pub fn minute_at_fraction(fraction: f32) -> u32 {
    let steps = DAY_MINUTES / SCRUB_STEP;
    (fraction.clamp(0.0, 1.0) * steps as f32).round() as u32 * SCRUB_STEP
}

/// A city's working hours as spans on home's day, each `(start, end)` a
/// fraction of the day. Two spans when the hours wrap past home's midnight.
pub fn work_spans(offset_minutes: i64) -> Vec<(f32, f32)> {
    let day = DAY_MINUTES as i64;
    let start = (WORK_START as i64 - offset_minutes).rem_euclid(day);
    let end = start + (WORK_END - WORK_START) as i64;
    let frac = |m: i64| m as f32 / day as f32;
    if end <= day {
        vec![(frac(start), frac(end))]
    } else {
        vec![(frac(start), 1.0), (0.0, frac(end - day))]
    }
}

/// `"1:08 AM"`.
pub fn clock_label(time: NaiveTime) -> String {
    time.format("%-I:%M %p").to_string()
}

/// `"Today"`, `"Tomorrow"`, `"Yesterday"`, or a count of days for the rest.
pub fn day_label(day_delta: i64) -> String {
    match day_delta {
        0 => "Today".to_string(),
        1 => "Tomorrow".to_string(),
        -1 => "Yesterday".to_string(),
        n if n > 0 => format!("+{n} days"),
        n => format!("\u{2212}{} days", -n),
    }
}

/// `"+8 hrs"`, `"−10 hrs"`, `"+13.5 hrs"`, `"+5.75 hrs"`.
pub fn offset_label(offset_minutes: i64) -> String {
    let sign = if offset_minutes < 0 { '\u{2212}' } else { '+' };
    let minutes = offset_minutes.abs();
    let hours = match minutes % 60 {
        0 => format!("{}", minutes / 60),
        30 => format!("{}.5", minutes / 60),
        _ => format!("{:.2}", minutes as f64 / 60.0),
    };
    let unit = if minutes == 60 { "hr" } else { "hrs" };
    format!("{sign}{hours} {unit}")
}

// ── Catalog ──────────────────────────────────────────────────────────────────

/// Cities people look for that are not themselves the name of a zone.
const ALIASES: &[(&str, Tz)] = &[
    ("Seattle", Tz::America__Los_Angeles),
    ("San Francisco", Tz::America__Los_Angeles),
    ("Portland", Tz::America__Los_Angeles),
    ("San Diego", Tz::America__Los_Angeles),
    ("Las Vegas", Tz::America__Los_Angeles),
    ("Salt Lake City", Tz::America__Denver),
    ("Austin", Tz::America__Chicago),
    ("Dallas", Tz::America__Chicago),
    ("Houston", Tz::America__Chicago),
    ("Minneapolis", Tz::America__Chicago),
    ("Boston", Tz::America__New_York),
    ("Washington DC", Tz::America__New_York),
    ("Atlanta", Tz::America__New_York),
    ("Miami", Tz::America__New_York),
    ("Philadelphia", Tz::America__New_York),
    ("Montreal", Tz::America__Toronto),
    ("Ottawa", Tz::America__Toronto),
    ("Rio de Janeiro", Tz::America__Sao_Paulo),
    ("Edinburgh", Tz::Europe__London),
    ("Manchester", Tz::Europe__London),
    ("Munich", Tz::Europe__Berlin),
    ("Hamburg", Tz::Europe__Berlin),
    ("Frankfurt", Tz::Europe__Berlin),
    ("Barcelona", Tz::Europe__Madrid),
    ("Milan", Tz::Europe__Rome),
    ("Geneva", Tz::Europe__Zurich),
    ("Mumbai", Tz::Asia__Kolkata),
    ("Delhi", Tz::Asia__Kolkata),
    ("Bangalore", Tz::Asia__Kolkata),
    ("Hyderabad", Tz::Asia__Kolkata),
    ("Chennai", Tz::Asia__Kolkata),
    ("Pune", Tz::Asia__Kolkata),
    ("Beijing", Tz::Asia__Shanghai),
    ("Shenzhen", Tz::Asia__Shanghai),
    ("Osaka", Tz::Asia__Tokyo),
    ("Canberra", Tz::Australia__Sydney),
    ("Wellington", Tz::Pacific__Auckland),
    ("Cape Town", Tz::Africa__Johannesburg),
    ("Abu Dhabi", Tz::Asia__Dubai),
    ("Tel Aviv", Tz::Asia__Jerusalem),
];

/// Every city that can be added, sorted by name: the city of each IANA zone,
/// plus [`ALIASES`].
pub fn catalog() -> &'static [City] {
    static CATALOG: OnceLock<Vec<City>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut cities: Vec<City> = chrono_tz::TZ_VARIANTS
            .iter()
            // Zones without a region ("UTC", "EST") and the Etc/GMT+5 family
            // are not places.
            .filter(|tz| tz.name().contains('/') && !tz.name().starts_with("Etc/"))
            .map(|tz| City::new(zone_city(*tz), *tz))
            .collect();
        cities.extend(ALIASES.iter().map(|(name, tz)| City::new(*name, *tz)));
        cities.sort_by_key(|city| city.name.to_lowercase());
        // The same city can be reachable through two zone names
        // (Asia/Calcutta and Asia/Kolkata are different cities, but
        // America/Indiana/Knox and America/Knox_IN are not); one row each.
        cities.dedup_by(|b, a| a.name.eq_ignore_ascii_case(&b.name));
        cities
    })
}

/// Catalog entries matching what has been typed so far: names that start with
/// it first, then names with a later word that starts with it. `taken` names
/// are left out.
pub fn suggest(query: &str, taken: &[&str], limit: usize) -> Vec<&'static City> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let free = |city: &&City| !taken.iter().any(|t| t.eq_ignore_ascii_case(&city.name));
    let starts = |city: &&City| city.name.to_lowercase().starts_with(&query);
    let word_starts = |city: &&City| {
        let name = city.name.to_lowercase();
        !name.starts_with(&query) && name.split([' ', '-']).any(|word| word.starts_with(&query))
    };
    catalog()
        .iter()
        .filter(free)
        .filter(starts)
        .chain(catalog().iter().filter(free).filter(word_starts))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn seattle_and_friends() -> Cities {
        Cities {
            home: City::new("Seattle", Tz::America__Los_Angeles),
            others: vec![
                City::new("Perth", Tz::Australia__Perth),
                City::new("London", Tz::Europe__London),
                City::new("Paris", Tz::Europe__Paris),
            ],
        }
    }

    /// 5:08 PM in Seattle on Saturday 12 December 2026.
    fn saturday_evening() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 13, 1, 8, 0).unwrap()
    }

    #[test]
    fn rows_run_west_to_east_and_describe_each_city_against_home() {
        let rows = times(&seattle_and_friends(), saturday_evening());
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Seattle", "London", "Paris", "Perth"]);

        let london = &rows[1];
        assert_eq!(clock_label(london.local.time()), "1:08 AM");
        assert_eq!(offset_label(london.offset_minutes), "+8 hrs");
        assert_eq!(day_label(london.day_delta), "Tomorrow");
        assert_eq!(london.phase, Phase::Asleep);

        let perth = &rows[3];
        assert_eq!(clock_label(perth.local.time()), "9:08 AM");
        assert_eq!(offset_label(perth.offset_minutes), "+16 hrs");
        assert_eq!(perth.phase, Phase::Work);

        assert!(rows[0].is_home);
        // 5:08 PM is still inside home's own 9 to 6.
        assert_eq!(rows[0].phase, Phase::Work);
        assert_eq!(rows[2].phase, Phase::Asleep);
    }

    #[test]
    fn scrubbing_moves_every_city_to_the_minute_picked_at_home() {
        let cities = seattle_and_friends();
        let at = scrubbed(&cities, saturday_evening(), 9 * 60);
        let rows = times(&cities, at);
        assert_eq!(clock_label(rows[0].local.time()), "9:00 AM");
        assert_eq!(clock_label(rows[1].local.time()), "5:00 PM");
        assert_eq!(day_label(rows[1].day_delta), "Today");
        assert_eq!(clock_label(rows[3].local.time()), "1:00 AM");
        assert_eq!(day_label(rows[3].day_delta), "Tomorrow");
    }

    #[test]
    fn the_scrubber_snaps_to_quarter_hours() {
        assert_eq!(minute_at_fraction(0.0), 0);
        assert_eq!(minute_at_fraction(0.5), 720);
        assert_eq!(minute_at_fraction(0.377), 540);
        assert_eq!(minute_at_fraction(1.7), DAY_MINUTES);
        assert_eq!(minute_at_fraction(-1.0), 0);
    }

    #[test]
    fn working_hours_are_laid_on_homes_day_and_wrap_at_midnight() {
        // Home itself: 9 to 6.
        assert_eq!(work_spans(0), vec![(0.375, 0.75)]);
        // London, 8 hours ahead: 1 AM to 10 AM at home.
        let london = work_spans(8 * 60);
        assert_eq!(london.len(), 1);
        assert!((london[0].0 - 1.0 / 24.0).abs() < 1e-6);
        assert!((london[0].1 - 10.0 / 24.0).abs() < 1e-6);
        // Perth, 16 ahead: 5 PM to 2 AM, split at midnight.
        let perth = work_spans(16 * 60);
        assert_eq!(perth.len(), 2);
        assert!((perth[0].0 - 17.0 / 24.0).abs() < 1e-6);
        assert_eq!(perth[0].1, 1.0);
        assert_eq!(perth[1].0, 0.0);
        assert!((perth[1].1 - 2.0 / 24.0).abs() < 1e-6);
    }

    #[test]
    fn offsets_read_naturally_including_half_and_quarter_hours() {
        assert_eq!(offset_label(0), "+0 hrs");
        assert_eq!(offset_label(60), "+1 hr");
        assert_eq!(offset_label(-600), "\u{2212}10 hrs");
        assert_eq!(offset_label(810), "+13.5 hrs");
        assert_eq!(offset_label(825), "+13.75 hrs");
        assert_eq!(day_label(2), "+2 days");
        assert_eq!(day_label(-1), "Yesterday");
    }

    #[test]
    fn the_saved_form_round_trips_and_bad_lines_are_dropped() {
        let london = City::new("London", Tz::Europe__London);
        assert_eq!(london.to_line(), "London|Europe/London");
        assert_eq!(City::parse("London|Europe/London"), Some(london));
        assert_eq!(City::parse("Nowhere|Mars/Olympus"), None);
        assert_eq!(City::parse("|Europe/London"), None);
        assert_eq!(City::parse("London"), None);
    }

    #[test]
    fn the_saved_home_name_only_applies_in_its_own_zone() {
        let saved = ["London|Europe/London".to_string(), "junk".to_string()];
        let at_home = Cities::from_saved(
            Tz::America__Los_Angeles,
            Some("Seattle|America/Los_Angeles"),
            &saved,
        );
        assert_eq!(at_home.home.name, "Seattle");
        assert_eq!(
            at_home.others,
            vec![City::new("London", Tz::Europe__London)]
        );

        let travelling =
            Cities::from_saved(Tz::Europe__Paris, Some("Seattle|America/Los_Angeles"), &[]);
        assert_eq!(travelling.home.name, "Paris");
    }

    #[test]
    fn adding_a_city_in_homes_zone_renames_home() {
        let mut cities = Cities::home_only(Tz::America__Los_Angeles);
        assert_eq!(cities.home.name, "Los Angeles");
        assert_eq!(
            cities.add(City::new("Seattle", Tz::America__Los_Angeles)),
            Added::RenamedHome
        );
        assert_eq!(cities.home.name, "Seattle");
        assert_eq!(
            cities.add(City::new("Perth", Tz::Australia__Perth)),
            Added::Added
        );
        assert_eq!(
            cities.add(City::new("perth", Tz::Australia__Perth)),
            Added::Duplicate
        );
        cities.remove("Perth");
        assert!(cities.others.is_empty());
        cities.remove("Seattle");
        assert_eq!(cities.home.name, "Seattle");
    }

    #[test]
    fn the_catalog_knows_zone_cities_and_the_ones_that_share_a_zone() {
        let find = |name: &str| catalog().iter().find(|c| c.name == name).map(|c| c.tz);
        assert_eq!(find("Perth"), Some(Tz::Australia__Perth));
        assert_eq!(find("Seattle"), Some(Tz::America__Los_Angeles));
        assert_eq!(find("Hyderabad"), Some(Tz::Asia__Kolkata));
        assert_eq!(find("UTC"), None);
        let mut names: Vec<_> = catalog().iter().map(|c| c.name.to_lowercase()).collect();
        let total = names.len();
        names.dedup();
        assert_eq!(names.len(), total, "no city is listed twice");
    }

    #[test]
    fn suggestions_prefer_the_start_of_a_name_and_skip_what_is_taken() {
        let names = |q: &str, taken: &[&str]| -> Vec<String> {
            suggest(q, taken, 5)
                .iter()
                .map(|c| c.name.clone())
                .collect()
        };
        assert_eq!(names("per", &[]), ["Perth"]);
        assert!(names("per", &["Perth"]).is_empty());
        assert_eq!(names("  SEAT ", &[]), ["Seattle"]);
        // "York" is the second word of New York.
        assert!(names("york", &[]).contains(&"New York".to_string()));
        assert!(names("", &[]).is_empty());
        assert!(names("zzzz", &[]).is_empty());
        assert!(suggest("s", &[], 5).len() <= 5);
    }
}
