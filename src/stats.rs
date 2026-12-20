//! What has been played, and how much of what: the numbers of the
//! Stats tab.
//!
//! MPD writes down each song it has played (the command `history` of
//! prietus/mpd-streaming, with the setting `history_file`); this module
//! turns that list into totals, a calendar and rankings.  What is in
//! the library comes from the commands `stats` and `count`, which every
//! MPD has.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, TimeZone, Timelike, Utc};

use crate::model::{Pairs, Service, Song, parse_entries};

/// A song which was played.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Play {
    /// When it started: seconds since 1970 (UTC).
    pub at: i64,
    /// For how long it played, without the pauses.
    pub played: f32,
    pub duration: Option<f32>,
    pub uri: String,
    pub title: String,
    /// The first artist of the song.
    pub artist: String,
    pub album: String,
    /// The artist of the album.
    pub album_artist: String,
    pub genres: Vec<String>,
    pub year: Option<i32>,
    /// As MPD decoded it, e.g. `96000:24:2`.
    pub format: String,
}

impl Play {
    /// Was it listened to, as opposed to skipped?  Half of it, or
    /// four minutes; half a minute where its length is unknown.
    pub fn counts(&self) -> bool {
        match self.duration {
            Some(duration) if duration > 0.0 => self.played >= (duration / 2.0).min(240.0),
            _ => self.played >= 30.0,
        }
    }

    fn source(&self) -> usize {
        if self.uri.starts_with(Service::Tidal.scheme()) {
            0
        } else if self.uri.starts_with(Service::Qobuz.scheme()) {
            1
        } else if self.uri.contains("://") {
            3
        } else {
            2
        }
    }

    fn quality(&self) -> usize {
        const LOSSY: [&str; 9] = ["mp3", "ogg", "opus", "m4a", "aac", "wma", "mpc", "mp2", "oga"];
        let extension = self.uri.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
        let mut parts = self.format.split(':');
        let (rate, bits) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        if self.format.is_empty() {
            3
        } else if rate.starts_with("dsd") || bits == "dsd" {
            0
        } else if (!self.uri.contains("://") && LOSSY.contains(&extension.as_str())) || bits == "f" {
            2
        } else if rate.parse::<u32>().is_ok_and(|r| r > 48000) || bits.parse::<u32>().is_ok_and(|b| b > 16) {
            0
        } else {
            1
        }
    }
}

pub const SOURCES: [&str; 4] = ["Tidal", "Qobuz", "Local files", "Radio"];
pub const QUALITIES: [&str; 4] = ["Better than CD", "CD quality", "Lossy", "Unknown"];

/// `2026-12-20T19:03:14Z` as seconds since 1970.
fn parse_time(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text).ok().map(|t| t.timestamp())
}

/// The year of a date as tags have it: `1959`, `1959-08-17`.
fn year_of(date: &str) -> Option<i32> {
    let digits: String = date.trim().chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok().filter(|y| digits.len() == 4 && (1000..3000).contains(y))
}

/// The answer to the command `history`.
pub fn parse_history(pairs: &Pairs) -> Vec<Play> {
    parse_entries(pairs, "")
        .into_iter()
        .filter_map(|entry| entry.song().cloned())
        .filter_map(|song: Song| {
            let at = parse_time(song.tag("started")?)?;
            let played: f32 = song.tag("played")?.parse().ok()?;
            Some(Play {
                at,
                played,
                duration: song.duration,
                title: song.title().to_owned(),
                artist: song.artists.first().cloned().unwrap_or_else(|| song.main_artist().to_owned()),
                album_artist: song.main_artist().to_owned(),
                genres: song.tag("Genre").map(|g| g.split(", ").map(|g| g.trim().to_owned()).filter(|g| !g.is_empty()).collect()).unwrap_or_default(),
                year: year_of(&song.date),
                album: song.album,
                format: song.format,
                uri: song.uri,
            })
        })
        .collect()
}

/// The time which the numbers are about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Period {
    Week,
    Month,
    Quarter,
    Year,
    All,
}

impl Period {
    pub const ALL: [Period; 5] = [Period::Week, Period::Month, Period::Quarter, Period::Year, Period::All];

    pub fn title(self) -> &'static str {
        match self {
            Period::Week => "7 days",
            Period::Month => "30 days",
            Period::Quarter => "13 weeks",
            Period::Year => "12 months",
            Period::All => "all time",
        }
    }

    pub fn step(self, back: bool) -> Period {
        let at = Period::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Period::ALL[(at + if back { Period::ALL.len() - 1 } else { 1 }) % Period::ALL.len()]
    }
}

/// The pages of the Stats tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    Top,
    Music,
    Library,
}

impl Page {
    pub const ALL: [Page; 4] = [Page::Overview, Page::Top, Page::Music, Page::Library];

    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Top => "Most played",
            Page::Music => "Genres & eras",
            Page::Library => "Library",
        }
    }

    pub fn step(self, back: bool) -> Page {
        let at = Page::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Page::ALL[(at + if back { Page::ALL.len() - 1 } else { 1 }) % Page::ALL.len()]
    }
}

/// What the Stats tab knows and shows.
pub struct View {
    pub page: Page,
    pub period: Period,
    /// The history of MPD as far as it is read, the oldest first.
    pub plays: Vec<Play>,
    /// Is it read to its end?
    pub complete: bool,
    pub loading: bool,
    /// Should MPD be asked for what is new?
    pub wanted: bool,
    pub error: Option<String>,
    pub library: Option<Library>,
    pub library_wanted: bool,
    pub library_error: Option<String>,
    /// The first line of the rankings.
    pub scroll: usize,
    /// The numbers of a period, and of what they were made: the
    /// number of plays, the period and the day.
    summary: Option<((usize, Period, i32), Arc<Summary>)>,
}

impl Default for View {
    fn default() -> View {
        View {
            page: Page::Overview,
            period: Period::Month,
            plays: Vec::new(),
            complete: false,
            loading: false,
            wanted: true,
            error: None,
            library: None,
            library_wanted: true,
            library_error: None,
            scroll: 0,
            summary: None,
        }
    }
}

impl View {
    /// Another MPD, or the same one again: everything is asked anew.
    pub fn reset(&mut self) {
        let (page, period) = (self.page, self.period);
        *self = View { page, period, ..View::default() };
    }

    /// The numbers of the period, made anew only when something has
    /// been played or the day is another.
    pub fn summary(&mut self) -> Arc<Summary> {
        let now = Local::now();
        let key = (self.plays.len(), self.period, now.num_days_from_ce());
        match &self.summary {
            Some((made_of, summary)) if *made_of == key => summary.clone(),
            _ => {
                let summary = Arc::new(summarize(&self.plays, self.period, &now));
                self.summary = Some((key, summary.clone()));
                summary
            }
        }
    }
}

/// One line of a ranking.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rank {
    pub name: String,
    /// E.g. the artist of an album.
    pub detail: String,
    pub secs: f64,
    pub plays: u32,
}

/// A column of the calendar: a day, a week, a month or a year.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bucket {
    /// Below the column, where there is room: `14`, `Dec`.
    pub tick: String,
    /// In full: `Mon 14 Dec`.
    pub label: String,
    pub secs: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    pub secs: f64,
    /// The songs which were listened to, and the ones which were
    /// skipped (see [`Play::counts`]).
    pub plays: u32,
    pub skips: u32,
    pub tracks: usize,
    pub artists: usize,
    pub albums: usize,
    /// The days of the period, and the ones with music.
    pub days: u32,
    pub active_days: u32,
    /// The most days in a row with music.
    pub streak: u32,
    pub best_day: Option<(String, f64)>,
    pub timeline: Vec<Bucket>,
    /// What a column of the timeline is: `day`, `week`, `month`, `year`.
    pub unit: &'static str,
    /// Monday to Sunday, each hour of the day.
    pub heat: [[f32; 24]; 7],
    pub top_artists: Vec<Rank>,
    pub top_albums: Vec<Rank>,
    pub top_tracks: Vec<Rank>,
    pub genres: Vec<Rank>,
    /// The seconds of the songs which have no genre.
    pub no_genre: f64,
    /// By the year of the music, the oldest first.
    pub decades: Vec<Rank>,
    /// As [`SOURCES`] and [`QUALITIES`].
    pub sources: [f64; 4],
    pub quality: [f64; 4],
}

/// The most lines of a ranking.
const TOP: usize = 60;

fn key(text: &str) -> String {
    text.trim().to_lowercase()
}

#[derive(Default)]
struct Tally {
    ranks: HashMap<String, Rank>,
}

impl Tally {
    fn add(&mut self, id: String, name: &str, detail: &str, secs: f64, counts: bool) {
        let rank = self.ranks.entry(id).or_insert_with(|| Rank { name: name.to_owned(), detail: detail.to_owned(), ..Rank::default() });
        rank.secs += secs;
        rank.plays += counts as u32;
    }

    fn len(&self) -> usize {
        self.ranks.len()
    }

    /// The ones with the most time first.
    fn top(self) -> Vec<Rank> {
        let mut ranks: Vec<Rank> = self.ranks.into_values().collect();
        ranks.sort_by(|a, b| b.secs.total_cmp(&a.secs).then_with(|| a.name.cmp(&b.name)));
        ranks.truncate(TOP);
        ranks
    }
}

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn month_name(date: NaiveDate) -> &'static str {
    MONTHS[date.month0() as usize]
}

fn day_label(date: NaiveDate) -> String {
    format!("{} {} {}", WEEKDAYS[date.weekday().num_days_from_monday() as usize], date.day(), month_name(date))
}

/// The first day of the month which is this many months before.
fn months_back(date: NaiveDate, months: u32) -> NaiveDate {
    let total = date.year() * 12 + date.month0() as i32 - months as i32;
    NaiveDate::from_ymd_opt(total.div_euclid(12), total.rem_euclid(12) as u32 + 1, 1).unwrap_or(date)
}

/// The columns of the calendar for a period which ends today; `first`
/// is the day of the oldest play.
fn buckets(period: Period, today: NaiveDate, first: Option<NaiveDate>) -> (Vec<(NaiveDate, Bucket)>, &'static str) {
    let days = |count: i64| -> Vec<(NaiveDate, Bucket)> {
        (0..count)
            .map(|i| {
                let date = today - Duration::days(count - 1 - i);
                let tick = if date.day() == 1 { month_name(date).to_owned() } else { date.day().to_string() };
                (date, Bucket { tick, label: day_label(date), secs: 0.0 })
            })
            .collect()
    };
    let months = |count: u32| -> Vec<(NaiveDate, Bucket)> {
        (0..count)
            .map(|i| {
                let date = months_back(today, count - 1 - i);
                let tick = if date.month() == 1 { format!("{}", date.year()) } else { month_name(date).to_owned() };
                (date, Bucket { tick, label: format!("{} {}", month_name(date), date.year()), secs: 0.0 })
            })
            .collect()
    };

    match period {
        Period::Week => (days(7), "day"),
        Period::Month => (days(30), "day"),
        Period::Quarter => (
            (0..13)
                .map(|i| {
                    let date = today - Duration::days(7 * (12 - i) + 6);
                    (date, Bucket { tick: format!("{} {}", date.day(), month_name(date)), label: format!("week from {}", day_label(date)), secs: 0.0 })
                })
                .collect(),
            "week",
        ),
        Period::Year => (months(12), "month"),
        Period::All => {
            let first = first.unwrap_or(today);
            let count = ((today.year() - first.year()) * 12 + today.month0() as i32 - first.month0() as i32 + 1).max(1) as u32;
            if count <= 36 {
                // at least half a year, so that one month is no wide block
                (months(count.max(6)), "month")
            } else {
                (
                    (first.year()..=today.year())
                        .filter_map(|year| NaiveDate::from_ymd_opt(year, 1, 1))
                        .map(|date| (date, Bucket { tick: date.year().to_string(), label: date.year().to_string(), secs: 0.0 }))
                        .collect(),
                    "year",
                )
            }
        }
    }
}

/// The numbers of a period which ends now.
pub fn summarize<Tz: TimeZone>(plays: &[Play], period: Period, now: &DateTime<Tz>) -> Summary {
    let zone = now.timezone();
    let local = |at: i64| Utc.timestamp_opt(at, 0).single().map(|t| t.with_timezone(&zone).naive_local());
    let today = now.naive_local().date();
    let first = plays.iter().filter_map(|p| local(p.at)).map(|t| t.date()).min();

    let (mut columns, unit) = buckets(period, today, first);
    let start = columns.first().map_or(today, |(date, _)| *date);

    let mut s = Summary { unit, days: ((today - start).num_days() + 1).max(1) as u32, ..Summary::default() };
    if period == Period::All {
        // not the empty months which only make the calendar wider
        s.days = first.map_or(1, |first| ((today - first).num_days() + 1).max(1) as u32);
    }

    let (mut artists, mut albums, mut tracks, mut genres, mut decades) = (Tally::default(), Tally::default(), Tally::default(), Tally::default(), Tally::default());
    let mut per_day: HashMap<NaiveDate, f64> = HashMap::new();
    let mut heard: HashSet<String> = HashSet::new();

    for play in plays {
        let Some(when) = local(play.at) else {
            continue;
        };
        let date = when.date();
        if date < start || date > today {
            continue;
        }
        let secs = play.played.max(0.0) as f64;
        let counts = play.counts();

        s.secs += secs;
        s.plays += counts as u32;
        s.skips += !counts as u32;
        *per_day.entry(date).or_default() += secs;

        // the column which begins last before this day
        if let Some((_, bucket)) = columns.iter_mut().rev().find(|(from, _)| *from <= date) {
            bucket.secs += secs;
        }

        // an hour of the week gets what was played in it
        let (mut at, mut left) = (when, secs);
        while left > 0.0 {
            let room = 3600.0 - (at.minute() * 60 + at.second()) as f64;
            let part = left.min(room);
            s.heat[at.weekday().num_days_from_monday() as usize][at.hour() as usize] += part as f32;
            left -= part;
            at += Duration::seconds(room as i64);
        }

        if !play.artist.is_empty() {
            artists.add(key(&play.artist), &play.artist, "", secs, counts);
        }
        if !play.album.is_empty() {
            albums.add(format!("{}\0{}", key(&play.album_artist), key(&play.album)), &play.album, &play.album_artist, secs, counts);
        }
        let track = if play.title.is_empty() { play.uri.clone() } else { format!("{}\0{}", key(&play.artist), key(&play.title)) };
        tracks.add(track.clone(), &play.title, &play.artist, secs, counts);
        if counts {
            heard.insert(track);
        }
        if play.genres.is_empty() {
            s.no_genre += secs;
        }
        for genre in &play.genres {
            // a song with two genres counts for each: the bars are
            // compared with each other, they are no parts of a whole
            genres.add(key(genre), genre, "", secs, counts);
        }
        if let Some(year) = play.year {
            let decade = year.div_euclid(10) * 10;
            decades.add(decade.to_string(), &format!("{decade}s"), "", secs, counts);
        }
        s.sources[play.source()] += secs;
        s.quality[play.quality()] += secs;
    }

    s.tracks = heard.len();
    s.artists = artists.len();
    s.albums = albums.len();
    s.active_days = per_day.len() as u32;
    s.best_day = per_day.iter().max_by(|a, b| a.1.total_cmp(b.1).then_with(|| b.0.cmp(a.0))).map(|(date, secs)| (day_label(*date), *secs));

    let mut dates: Vec<NaiveDate> = per_day.into_keys().collect();
    dates.sort();
    let mut run = 0;
    for (i, date) in dates.iter().enumerate() {
        run = if i > 0 && *date - dates[i - 1] == Duration::days(1) { run + 1 } else { 1 };
        s.streak = s.streak.max(run);
    }

    s.timeline = columns.into_iter().map(|(_, bucket)| bucket).collect();
    s.top_artists = artists.top();
    s.top_albums = albums.top();
    s.top_tracks = tracks.top();
    s.genres = genres.top();
    s.decades = decades.top();
    s.decades.sort_by(|a, b| a.name.cmp(&b.name));
    s
}

/// What is in the library of MPD.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    pub artists: u64,
    pub albums: u64,
    pub songs: u64,
    pub secs: u64,
    /// By the length of their songs, the longest first.
    pub genres: Vec<Rank>,
    /// The oldest first.
    pub decades: Vec<Rank>,
    /// The songs which have no genre, and no year.
    pub no_genre: u64,
    pub no_year: u64,
}

/// The groups of the answer to `count group TAG`: the value of the
/// tag, the number of songs and their length.
fn groups(pairs: &Pairs, tag: &str) -> Vec<(String, u64, u64)> {
    let mut out: Vec<(String, u64, u64)> = Vec::new();
    for (k, v) in pairs {
        if k == tag {
            out.push((v.clone(), 0, 0));
        } else if let Some(last) = out.last_mut() {
            match k.as_str() {
                "songs" => last.1 = v.parse().unwrap_or(0),
                "playtime" => last.2 = v.parse().unwrap_or(0),
                _ => {}
            }
        }
    }
    out
}

impl Library {
    /// From the answers to `stats`, `count group genre` and `count
    /// group date`.
    pub fn parse(stats: &Pairs, by_genre: &Pairs, by_date: &Pairs) -> Library {
        let number = |name: &str| stats.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.parse::<u64>().ok()).unwrap_or(0);
        let mut library = Library { artists: number("artists"), albums: number("albums"), songs: number("songs"), secs: number("db_playtime"), ..Library::default() };

        let mut genres = Tally::default();
        for (genre, songs, secs) in groups(by_genre, "Genre") {
            if genre.trim().is_empty() {
                library.no_genre += songs;
            } else {
                let rank = genres.ranks.entry(key(&genre)).or_insert_with(|| Rank { name: genre.trim().to_owned(), ..Rank::default() });
                rank.secs += secs as f64;
                rank.plays += songs as u32;
            }
        }
        library.genres = genres.top();

        let mut decades = Tally::default();
        for (date, songs, secs) in groups(by_date, "Date") {
            match year_of(&date) {
                Some(year) => {
                    let decade = year.div_euclid(10) * 10;
                    let rank = decades.ranks.entry(decade.to_string()).or_insert_with(|| Rank { name: format!("{decade}s"), ..Rank::default() });
                    rank.secs += secs as f64;
                    rank.plays += songs as u32;
                }
                None => library.no_year += songs,
            }
        }
        library.decades = decades.top();
        library.decades.sort_by(|a, b| a.name.cmp(&b.name));
        library
    }
}

/// `38 h 12 min`, `12 min`, `45 s`: time which adds up, without days.
pub fn fmt_span(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let (h, m) = (s / 3600, s / 60 % 60);
    if h >= 100 {
        format!("{h} h")
    } else if h > 0 {
        format!("{h} h {m:02} min")
    } else if m > 0 {
        format!("{m} min")
    } else {
        format!("{s} s")
    }
}

/// The same in little room: `38 h`, `2.5 h`, `12 m`.
pub fn fmt_short(secs: f64) -> String {
    let hours = secs / 3600.0;
    if hours >= 10.0 {
        format!("{hours:.0} h")
    } else if hours >= 1.0 {
        format!("{hours:.1} h")
    } else if secs >= 60.0 {
        format!("{:.0} m", secs / 60.0)
    } else {
        format!("{secs:.0} s")
    }
}

/// A mark on a scale of time: `30 min`, `1.5 h`, `6 h`.
pub fn fmt_axis(secs: f64) -> String {
    let trim = |n: f64| if (n - n.round()).abs() < 0.05 { format!("{n:.0}") } else { format!("{n:.1}") };
    if secs <= 0.0 {
        "0".to_owned()
    } else if secs >= 3600.0 {
        format!("{} h", trim(secs / 3600.0))
    } else {
        format!("{} min", trim(secs / 60.0))
    }
}

/// A round number at or above this one for the top of a scale of
/// time, in seconds, and what to call it.
pub fn scale_top(secs: f64) -> (f64, String) {
    const MINUTES: [f64; 6] = [1.0, 2.0, 5.0, 10.0, 20.0, 30.0];
    const HOURS: [f64; 13] = [1.0, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 36.0, 48.0, 72.0, 96.0];
    if let Some(m) = MINUTES.iter().find(|m| **m * 60.0 >= secs) {
        return (m * 60.0, format!("{m:.0} min"));
    }
    if let Some(h) = HOURS.iter().find(|h| **h * 3600.0 >= secs) {
        return (h * 3600.0, format!("{h:.0} h"));
    }
    let hours = (secs / 3600.0 / 50.0).ceil() * 50.0;
    (hours * 3600.0, format!("{hours:.0} h"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    fn pairs(text: &str) -> Pairs {
        // a value may be empty: "Genre: "
        text.lines().filter_map(|l| l.trim_start().split_once(": ")).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    fn play(at: &str, played: f32, artist: &str, title: &str) -> Play {
        Play {
            at: parse_time(at).unwrap(),
            played,
            duration: Some(200.0),
            uri: format!("{artist}/{title}.flac"),
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: "Album".to_owned(),
            album_artist: artist.to_owned(),
            genres: vec!["Jazz".to_owned()],
            year: Some(1959),
            format: "44100:16:2".to_owned(),
        }
    }

    #[test]
    fn the_history_of_mpd() {
        let plays = parse_history(&pairs(
            "file: tidal://track/1730142
             Format: 96000:24:2
             Title: So What
             Artist: Miles Davis
             Artist: John Coltrane
             AlbumArtist: Miles Davis
             Album: Kind Of Blue
             Genre: Jazz
             Genre: Modal Jazz
             Date: 1959-08-17
             Time: 562
             duration: 562.000
             started: 2026-12-20T19:03:14Z
             played: 562.013
             file: Test/01.mp3
             Title: Tone
             duration: 40.000
             started: 2026-12-20T19:13:00Z
             played: 3.5
             file: broken.flac
             Title: No time",
        ));
        assert_eq!(plays.len(), 2);
        let p = &plays[0];
        assert_eq!((p.at, p.played, p.duration), (1797793394, 562.013, Some(562.0)));
        assert_eq!((p.title.as_str(), p.artist.as_str(), p.album_artist.as_str(), p.album.as_str()), ("So What", "Miles Davis", "Miles Davis", "Kind Of Blue"));
        assert_eq!((p.genres.clone(), p.year, p.format.as_str()), (vec!["Jazz".to_owned(), "Modal Jazz".to_owned()], Some(1959), "96000:24:2"));
        assert!(p.counts());
        assert_eq!((p.source(), p.quality()), (0, 0));
        assert!(!plays[1].counts());
        assert_eq!(plays[1].source(), 2);
    }

    #[test]
    fn what_counts_and_what_it_is() {
        let mut p = play("2026-12-20T10:00:00Z", 100.0, "A", "B");
        assert!(p.counts());
        p.played = 99.0;
        assert!(!p.counts());
        // a long piece: four minutes are enough
        p.duration = Some(3600.0);
        p.played = 240.0;
        assert!(p.counts());
        // a radio stream
        p.duration = None;
        p.played = 29.0;
        assert!(!p.counts());
        p.played = 31.0;
        assert!(p.counts());

        let quality = |uri: &str, format: &str| Play { uri: uri.to_owned(), format: format.to_owned(), ..Play::default() }.quality();
        assert_eq!(quality("a.flac", "44100:16:2"), 1);
        assert_eq!(quality("a.flac", "48000:24:2"), 0);
        assert_eq!(quality("qobuz://track/1", "192000:24:2"), 0);
        assert_eq!(quality("a.dsf", "dsd64:2"), 0);
        // the decoder of MP3 makes 24 bit of it
        assert_eq!(quality("a.mp3", "44100:24:2"), 2);
        assert_eq!(quality("tidal://track/1", "44100:f:2"), 2);
        assert_eq!(quality("a.flac", ""), 3);
        assert_eq!(Play { uri: "http://example.com/radio".to_owned(), ..Play::default() }.source(), 3);
        assert_eq!(Play { uri: "qobuz://track/1".to_owned(), ..Play::default() }.source(), 1);
    }

    #[test]
    fn a_week() {
        // one hour east of UTC; "now" is Sunday 20 December, 21:00
        let zone = FixedOffset::east_opt(3600).unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 20, 21, 0, 0).unwrap();
        let mut plays = vec![
            // Saturday 19th, 00:30 local: the day before in UTC
            play("2026-12-18T23:30:00Z", 200.0, "Miles Davis", "So What"),
            play("2026-12-19T10:00:00Z", 200.0, "Miles Davis", "So What"),
            play("2026-12-19T10:05:00Z", 20.0, "miles davis", "Blue in Green"),
            // Sunday, from 19:50 local: 10 minutes in that hour, 5 in the next
            Play { duration: Some(900.0), ..play("2026-12-20T18:50:00Z", 900.0, "Bill Evans", "Peace Piece") },
            // too old for a week: the 13th
            play("2026-12-13T12:00:00Z", 200.0, "Old", "Song"),
        ];
        plays[3].genres = vec![];
        plays[3].year = Some(1962);
        plays[3].format = "96000:24:2".to_owned();
        plays[3].uri = "qobuz://track/9".to_owned();

        let s = summarize(&plays, Period::Week, &now);
        assert_eq!((s.secs, s.plays, s.skips), (1320.0, 3, 1));
        assert_eq!((s.tracks, s.artists, s.albums), (2, 2, 2));
        assert_eq!((s.days, s.active_days, s.streak), (7, 2, 2));
        assert_eq!(s.best_day, Some(("Sun 20 Dec".to_owned(), 900.0)));
        assert_eq!(s.unit, "day");
        assert_eq!(s.timeline.iter().map(|b| b.tick.as_str()).collect::<Vec<_>>(), ["14", "15", "16", "17", "18", "19", "20"]);
        assert_eq!(s.timeline.iter().map(|b| b.secs).collect::<Vec<_>>(), [0.0, 0.0, 0.0, 0.0, 0.0, 420.0, 900.0]);
        assert_eq!(s.timeline[5].label, "Sat 19 Dec");
        // Saturday 0 h and 11 h, Sunday 19 h and 20 h
        assert_eq!((s.heat[5][0], s.heat[5][11], s.heat[6][19], s.heat[6][20]), (200.0, 220.0, 600.0, 300.0));
        assert_eq!(s.heat.iter().flatten().sum::<f32>(), 1320.0);

        assert_eq!(s.top_artists.iter().map(|r| (r.name.as_str(), r.secs, r.plays)).collect::<Vec<_>>(), [("Bill Evans", 900.0, 1), ("Miles Davis", 420.0, 2)]);
        assert_eq!(s.top_tracks[1], Rank { name: "So What".to_owned(), detail: "Miles Davis".to_owned(), secs: 400.0, plays: 2 });
        assert_eq!(s.top_albums[0].detail, "Bill Evans");
        assert_eq!(s.genres.iter().map(|r| (r.name.as_str(), r.secs)).collect::<Vec<_>>(), [("Jazz", 420.0)]);
        assert_eq!(s.no_genre, 900.0);
        assert_eq!(s.decades.iter().map(|r| (r.name.as_str(), r.secs)).collect::<Vec<_>>(), [("1950s", 420.0), ("1960s", 900.0)]);
        assert_eq!(s.sources, [0.0, 900.0, 420.0, 0.0]);
        assert_eq!(s.quality, [900.0, 420.0, 0.0, 0.0]);

        // nothing at all
        let s = summarize(&[], Period::Month, &now);
        assert_eq!((s.secs, s.plays, s.days, s.streak, s.best_day.clone()), (0.0, 0, 30, 0, None));
        assert_eq!(s.timeline.len(), 30);
        assert_eq!((s.timeline[0].tick.as_str(), s.timeline[10].tick.as_str(), s.timeline[29].tick.as_str()), ("21", "Dec", "20"));
    }

    #[test]
    fn longer_periods() {
        let zone = FixedOffset::east_opt(0).unwrap();
        let now = zone.with_ymd_and_hms(2026, 12, 20, 12, 0, 0).unwrap();
        let plays = vec![
            play("2025-03-10T12:00:00Z", 100.0, "A", "One"),
            play("2026-01-31T12:00:00Z", 200.0, "A", "One"),
            play("2026-09-20T12:00:00Z", 300.0, "A", "One"),
            play("2026-09-27T12:00:00Z", 400.0, "A", "One"),
            play("2026-12-20T11:00:00Z", 500.0, "A", "One"),
        ];

        // 13 weeks which end today: the first begins on 21 September
        let s = summarize(&plays, Period::Quarter, &now);
        assert_eq!((s.unit, s.timeline.len(), s.days), ("week", 13, 91));
        assert_eq!(s.timeline[0].tick, "21 Sep");
        assert_eq!((s.timeline[0].secs, s.timeline[12].secs, s.secs), (400.0, 500.0, 900.0));
        assert_eq!(s.timeline[12].label, "week from Mon 14 Dec");

        // the 12 months up to this one
        let s = summarize(&plays, Period::Year, &now);
        assert_eq!((s.unit, s.timeline.len()), ("month", 12));
        assert_eq!(s.timeline.iter().map(|b| b.tick.as_str()).collect::<Vec<_>>(), ["2026", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]);
        assert_eq!((s.timeline[0].secs, s.timeline[8].secs, s.timeline[11].secs, s.secs), (200.0, 700.0, 500.0, 1400.0));

        // everything: from the month of the first play
        let s = summarize(&plays, Period::All, &now);
        assert_eq!((s.unit, s.timeline.len(), s.secs), ("month", 22, 1500.0));
        assert_eq!((s.timeline[0].label.as_str(), s.timeline[0].secs), ("Mar 2025", 100.0));
        assert_eq!(s.days, 651);
        assert_eq!((s.plays, s.tracks, s.streak), (5, 1, 1));

        // many years: a column for each
        let mut old = plays.clone();
        old.push(play("2019-06-01T12:00:00Z", 50.0, "A", "One"));
        let s = summarize(&old, Period::All, &now);
        assert_eq!((s.unit, s.timeline.len()), ("year", 8));
        assert_eq!((s.timeline[0].tick.as_str(), s.timeline[0].secs, s.timeline[7].secs), ("2019", 50.0, 1400.0));

        assert_eq!(Period::Week.step(true), Period::All);
        assert_eq!(Period::All.step(false), Period::Week);
    }

    #[test]
    fn the_library() {
        let library = Library::parse(
            &pairs("artists: 355\nalbums: 419\nsongs: 5922\ndb_playtime: 1648781\nuptime: 5"),
            &pairs("Genre: \nsongs: 845\nplaytime: 221814\nGenre: Jazz\nsongs: 12\nplaytime: 3000\nGenre: Rock\nsongs: 50\nplaytime: 12000\nGenre: jazz\nsongs: 1\nplaytime: 177"),
            &pairs("Date: \nsongs: 763\nplaytime: 1\nDate: 1954\nsongs: 7\nplaytime: 2778\nDate: 1955-01-01\nsongs: 14\nplaytime: 2661\nDate: 2001\nsongs: 3\nplaytime: 600\nDate: unknown\nsongs: 2\nplaytime: 9"),
        );
        assert_eq!((library.artists, library.albums, library.songs, library.secs), (355, 419, 5922, 1648781));
        assert_eq!(library.genres.iter().map(|r| (r.name.as_str(), r.secs, r.plays)).collect::<Vec<_>>(), [("Rock", 12000.0, 50), ("Jazz", 3177.0, 13)]);
        assert_eq!(library.decades.iter().map(|r| (r.name.as_str(), r.secs, r.plays)).collect::<Vec<_>>(), [("1950s", 5439.0, 21), ("2000s", 600.0, 3)]);
        assert_eq!((library.no_genre, library.no_year), (845, 765));
    }

    #[test]
    fn time_in_words() {
        assert_eq!(fmt_span(45.0), "45 s");
        assert_eq!(fmt_span(12.0 * 60.0), "12 min");
        assert_eq!(fmt_span(38.0 * 3600.0 + 5.0 * 60.0), "38 h 05 min");
        assert_eq!(fmt_span(250.0 * 3600.0 + 1800.0), "250 h");
        assert_eq!((fmt_short(40.0), fmt_short(720.0), fmt_short(9000.0), fmt_short(40.0 * 3600.0)), ("40 s".to_owned(), "12 m".to_owned(), "2.5 h".to_owned(), "40 h".to_owned()));
        assert_eq!(scale_top(50.0), (60.0, "1 min".to_owned()));
        assert_eq!(scale_top(1500.0), (1800.0, "30 min".to_owned()));
        assert_eq!(scale_top(2000.0), (3600.0, "1 h".to_owned()));
        assert_eq!(scale_top(5.0 * 3600.0), (6.0 * 3600.0, "6 h".to_owned()));
        assert_eq!(scale_top(130.0 * 3600.0), (150.0 * 3600.0, "150 h".to_owned()));
        assert_eq!((fmt_axis(0.0), fmt_axis(900.0), fmt_axis(150.0), fmt_axis(5400.0), fmt_axis(6.0 * 3600.0)), ("0".to_owned(), "15 min".to_owned(), "2.5 min".to_owned(), "1.5 h".to_owned(), "6 h".to_owned()));
        assert_eq!((Page::Overview.step(true), Page::Library.step(false)), (Page::Library, Page::Overview));
    }
}
