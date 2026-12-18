//! Lyrics from lrclib.net, a free database which needs no account.

use std::time::Duration;

use serde_json::Value;

use crate::model::Song;

const BASE: &str = "https://lrclib.net/api";

pub struct Lyrics {
    /// Each line with the second at which it begins, if that is known.
    pub lines: Vec<(Option<f32>, String)>,
    pub instrumental: bool,
}

impl Lyrics {
    pub fn synced(&self) -> bool {
        self.lines.first().is_some_and(|l| l.0.is_some())
    }

    /// The line which is being sung at this second.
    pub fn current(&self, elapsed: f32) -> Option<usize> {
        self.lines.iter().rposition(|(time, _)| time.is_some_and(|t| t <= elapsed))
    }
}

/// `[01:02.50] text`; a line may have several times.
fn parse_lrc(text: &str) -> Vec<(Option<f32>, String)> {
    let mut out = Vec::new();

    for line in text.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some((tag, tail)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some(time) = tag.split_once(':').and_then(|(m, s)| Some(m.parse::<f32>().ok()? * 60.0 + s.parse::<f32>().ok()?)) else {
                // e.g. [ar:Artist]
                times.clear();
                rest = "";
                break;
            };
            times.push(time);
            rest = tail.trim_start();
        }
        out.extend(times.into_iter().map(|t| (Some(t), rest.to_owned())));
    }

    out.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    out
}

fn from_json(v: &Value) -> Option<Lyrics> {
    if let Some(text) = v["syncedLyrics"].as_str().filter(|t| !t.trim().is_empty()) {
        let lines = parse_lrc(text);
        if !lines.is_empty() {
            return Some(Lyrics { lines, instrumental: false });
        }
    }
    if let Some(text) = v["plainLyrics"].as_str().filter(|t| !t.trim().is_empty()) {
        let lines = text.lines().map(|l| (None, l.trim().to_owned())).collect();
        return Some(Lyrics { lines, instrumental: false });
    }
    if v["instrumental"].as_bool() == Some(true) {
        return Some(Lyrics { lines: Vec::new(), instrumental: true });
    }
    None
}

/// "Matador (Remasterizado 2008)" is "Matador" for this purpose.
fn plain_title(title: &str) -> &str {
    const NOISE: [&str; 9] = ["remaster", "version", "versión", "mono", "stereo", "edit", "deluxe", "bonus", "live"];

    for separator in [" (", " [", " - "] {
        if let Some((head, tail)) = title.split_once(separator) {
            let tail = tail.to_lowercase();
            if !head.is_empty() && NOISE.iter().any(|n| tail.contains(n)) {
                return head;
            }
        }
    }
    title
}

fn get(agent: &ureq::Agent, path: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let mut request = agent.get(format!("{BASE}{path}"));
    for (key, value) in query {
        request = request.query(*key, *value);
    }

    let mut response = request.call().map_err(|e| format!("lrclib.net: {e}"))?;
    match response.status().as_u16() {
        200 => {
            let text = response.body_mut().read_to_string().map_err(|e| format!("lrclib.net: {e}"))?;
            serde_json::from_str(&text).map(Some).map_err(|e| format!("lrclib.net: {e}"))
        }
        404 => Ok(None),
        status => Err(format!("lrclib.net: HTTP status {status}")),
    }
}

/// Looks for the lyrics of this song.  This blocks.
pub fn fetch(song: &Song) -> Result<Option<Lyrics>, String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .user_agent(concat!("venus/", env!("CARGO_PKG_VERSION")))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let title = song.title();
    let artist = song.artist.split(", ").next().unwrap_or_default();

    // the exact recording
    if let (Some(duration), false, false) = (song.duration, song.album.is_empty(), artist.is_empty()) {
        let duration = format!("{}", duration.round() as u32);
        let query = [("track_name", title), ("artist_name", artist), ("album_name", song.album.as_str()), ("duration", duration.as_str())];
        if let Some(lyrics) = get(&agent, "/get", &query)?.as_ref().and_then(from_json) {
            return Ok(Some(lyrics));
        }
    }

    // any recording of it which is about as long
    let mut query = vec![("track_name", plain_title(title))];
    if !artist.is_empty() {
        query.push(("artist_name", artist));
    }
    let Some(Value::Array(found)) = get(&agent, "/search", &query)? else {
        return Ok(None);
    };

    let distance = |v: &Value| match (song.duration, v["duration"].as_f64()) {
        (Some(a), Some(b)) => (a - b as f32).abs(),
        _ => 0.0,
    };
    let best = found
        .iter()
        .filter(|v| distance(v) <= 4.0)
        .filter_map(|v| Some((v, from_json(v)?)))
        .min_by(|(a, la), (b, lb)| {
            // synced first, then the closest
            lb.synced().cmp(&la.synced()).then(distance(a).total_cmp(&distance(b)))
        });
    Ok(best.map(|(_, lyrics)| lyrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc() {
        let lines = parse_lrc("[ar:Somebody]\n[00:12.50] one\n[01:00.00][00:30.00]again\n[00:20.00]\nno time");
        let times: Vec<f32> = lines.iter().map(|l| l.0.unwrap()).collect();
        assert_eq!(times, [12.5, 20.0, 30.0, 60.0]);
        assert_eq!(lines[0].1, "one");
        assert_eq!(lines[1].1, "");
        assert_eq!(lines[3].1, "again");

        let lyrics = Lyrics { lines, instrumental: false };
        assert!(lyrics.synced());
        assert_eq!(lyrics.current(5.0), None);
        assert_eq!(lyrics.current(12.5), Some(0));
        assert_eq!(lyrics.current(45.0), Some(2));
        assert_eq!(lyrics.current(500.0), Some(3));
    }

    #[test]
    fn json() {
        let v: Value = serde_json::from_str(r#"{"syncedLyrics":null,"plainLyrics":"a\nb","instrumental":false}"#).unwrap();
        let lyrics = from_json(&v).unwrap();
        assert!(!lyrics.synced());
        assert_eq!(lyrics.lines.len(), 2);

        let v: Value = serde_json::from_str(r#"{"syncedLyrics":"","plainLyrics":"","instrumental":true}"#).unwrap();
        assert!(from_json(&v).unwrap().instrumental);

        let v: Value = serde_json::from_str(r#"{"instrumental":false}"#).unwrap();
        assert!(from_json(&v).is_none());
    }

    #[test]
    fn titles() {
        assert_eq!(plain_title("Matador (Remasterizado 2008)"), "Matador");
        assert_eq!(plain_title("Dreams - 2004 Remaster"), "Dreams");
        assert_eq!(plain_title("Song (Part 1)"), "Song (Part 1)");
        assert_eq!(plain_title("So What"), "So What");
    }
}
