//! What the world knows about an album and its artist: MusicBrainz for
//! the facts and the credits, Wikipedia for the biography.  Neither
//! needs an account.  Everything here blocks.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

const MB: &str = "https://musicbrainz.org/ws/2";

/// MusicBrainz has no keys: it wants to know which program asks and
/// where to complain about it.
const USER_AGENT: &str = concat!("venus/", env!("CARGO_PKG_VERSION"), " ( ", env!("CARGO_PKG_REPOSITORY"), " )");

/// MusicBrainz allows one request per second.
static LAST_MB: Mutex<Option<Instant>> = Mutex::new(None);

#[derive(Clone, Debug, Default)]
pub struct AlbumInfo {
    pub facts: Vec<(String, String)>,
    /// Role and name, e.g. producer.
    pub credits: Vec<(String, String)>,
    /// The paragraphs of what a critic has written about it.
    pub review: Vec<String>,
    /// Who tells all this, e.g. `Qobuz`.
    pub source: String,
    /// The label, and what Qobuz calls it, if MPD tells.
    pub label: Option<(String, String)>,
    /// The addresses of the booklets (PDF files).
    pub booklets: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistInfo {
    pub facts: Vec<(String, String)>,
    pub bio: String,
    /// Where the biography comes from, e.g. `es.wikipedia.org`.
    pub bio_source: String,
    /// The names of artists who sound alike.
    pub similar: Vec<String>,
}

fn agent() -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(USER_AGENT)
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

/// What a server answered: its status, its text, and how long it
/// asks to wait before the next try.
struct Answer {
    status: u16,
    text: String,
    retry_after: Option<Duration>,
}

fn fetch(agent: &ureq::Agent, url: &str, query: &[(&str, &str)]) -> Result<Answer, String> {
    let host = url.split('/').nth(2).unwrap_or(url).to_owned();
    let mut request = agent.get(url);
    for (key, value) in query {
        request = request.query(*key, *value);
    }

    let mut response = request.call().map_err(|e| format!("{host}: {e}"))?;
    let retry_after = response.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok()).map(Duration::from_secs);
    let text = response.body_mut().read_to_string().map_err(|e| format!("{host}: {e}"))?;
    Ok(Answer { status: response.status().as_u16(), text, retry_after })
}

fn parse(url: &str, status: u16, text: &str) -> Result<Option<Value>, String> {
    let host = url.split('/').nth(2).unwrap_or(url);
    match status {
        200 => serde_json::from_str(text).map(Some).map_err(|e| format!("{host}: {e}")),
        400 | 404 => Ok(None),
        // this is not about us: the server has too much to do
        429 | 503 => Err(format!("{host} is busy right now (HTTP status {status})")),
        500..=599 => Err(format!("{host} has a problem of its own (HTTP status {status})")),
        _ => Err(format!("{host}: HTTP status {status}")),
    }
}

/// Is this the status of a server which may answer the next time?
fn passing(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504)
}

/// How long to wait before trying again, after this number of tries:
/// longer each time, and never less than the server asks for.
fn patience(tries: usize, asked: Option<Duration>) -> Option<Duration> {
    const WAITS: [u64; 5] = [1500, 3000, 5000, 8000, 8000];
    let wait = Duration::from_millis(*WAITS.get(tries.checked_sub(1)?)?);
    Some(wait.max(asked.unwrap_or_default().min(Duration::from_secs(15))))
}

fn get(agent: &ureq::Agent, url: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let answer = fetch(agent, url, query)?;
    parse(url, answer.status, &answer.text)
}

fn musicbrainz(agent: &ureq::Agent, path: &str, query: &[(&str, &str)]) -> Result<Option<Value>, String> {
    let url = format!("{MB}{path}");
    let mut query = query.to_vec();
    query.push(("fmt", "json"));

    let mut tries = 0;
    loop {
        {
            let mut last = LAST_MB.lock().unwrap();
            if let Some(wait) = last.and_then(|t| Duration::from_millis(1100).checked_sub(t.elapsed())) {
                std::thread::sleep(wait);
            }
            *last = Some(Instant::now());
        }

        let answer = fetch(agent, &url, &query)?;
        tries += 1;
        // "too many requests", also when others ask too much: its
        // search is busy for everybody quite often
        if passing(answer.status)
            && let Some(wait) = patience(tries, answer.retry_after)
        {
            std::thread::sleep(wait);
            continue;
        }
        return parse(&url, answer.status, &answer.text);
    }
}

/// Quotes a value for the search of MusicBrainz.
fn lucene(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// "Crises (2013 Remaster)" is "Crises" for this purpose.
fn plain_album(title: &str) -> &str {
    match title.split_once(" (").or_else(|| title.split_once(" [")) {
        Some((head, _)) if !head.is_empty() => head,
        _ => title,
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn names(v: &Value, max: usize) -> String {
    let mut items: Vec<(&str, i64)> =
        v.as_array().into_iter().flatten().filter_map(|g| Some((g["name"].as_str()?, g["count"].as_i64().unwrap_or(0)))).collect();
    items.sort_by_key(|(_, count)| -count);
    items.iter().take(max).map(|(name, _)| *name).collect::<Vec<_>>().join(", ")
}

fn uuid(s: &str) -> Option<&str> {
    let id = s.split(", ").next()?.trim();
    (id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then_some(id)
}

fn find_release(agent: &ureq::Agent, artist: &str, album: &str) -> Result<Option<String>, String> {
    for title in [album, plain_album(album)] {
        let mut query = format!("release:{}", lucene(title));
        if !artist.is_empty() {
            query.push_str(&format!(" AND artist:{}", lucene(artist)));
        }
        let Some(found) = musicbrainz(agent, "/release/", &[("query", &query), ("limit", "5")])? else {
            continue;
        };
        let best = found["releases"].as_array().into_iter().flatten().find(|r| r["score"].as_i64().unwrap_or(0) >= 85);
        if let Some(id) = best.and_then(|r| r["id"].as_str()) {
            return Ok(Some(id.to_owned()));
        }
        if title == plain_album(album) {
            break;
        }
    }
    Ok(None)
}

/// `mbid`: the tag MUSICBRAINZ_ALBUMID, if the song has one.
pub fn album(artist: &str, album: &str, mbid: Option<&str>) -> Result<Option<AlbumInfo>, String> {
    let agent = agent();
    let id = match mbid.and_then(uuid) {
        Some(id) => id.to_owned(),
        None => match find_release(&agent, artist, album)? {
            Some(id) => id,
            None => return Ok(None),
        },
    };

    let inc = "labels+release-groups+genres+artist-rels+media";
    let Some(r) = musicbrainz(&agent, &format!("/release/{id}"), &[("inc", inc)])? else {
        return Ok(None);
    };

    let mut info = AlbumInfo { source: "MusicBrainz".to_owned(), ..AlbumInfo::default() };
    let mut fact = |name: &str, value: String| {
        if !value.trim().is_empty() {
            info.facts.push((name.to_owned(), value));
        }
    };

    let group = &r["release-group"];
    let mut kind = text(&group["primary-type"]);
    for secondary in group["secondary-types"].as_array().into_iter().flatten().filter_map(|s| s.as_str()) {
        kind.push_str(&format!(" · {secondary}"));
    }
    fact("Type", kind);
    fact("First out", text(&group["first-release-date"]));
    let country = text(&r["country"]);
    let released = text(&r["date"]);
    fact("This release", if country.is_empty() || released.is_empty() { released } else { format!("{released} ({country})") });

    let labels: Vec<String> = r["label-info"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let name = l["label"]["name"].as_str()?;
            Some(match l["catalog-number"].as_str().filter(|c| !c.is_empty()) {
                Some(number) => format!("{name} ({number})"),
                None => name.to_owned(),
            })
        })
        .collect();
    fact("Label", labels.join(", "));

    let media: Vec<String> = r["media"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| format!("{} · {} tracks", m["format"].as_str().unwrap_or("Medium"), m["track-count"].as_i64().unwrap_or(0)))
        .collect();
    fact("Medium", media.join(", "));
    fact("Barcode", text(&r["barcode"]));

    let genres = names(&group["genres"], 6);
    fact("Genres", if genres.is_empty() { names(&r["genres"], 6) } else { genres });
    fact("MusicBrainz", format!("musicbrainz.org/release/{id}"));

    for relation in r["relations"].as_array().into_iter().flatten() {
        let Some(name) = relation["artist"]["name"].as_str() else {
            continue;
        };
        let mut role = text(&relation["type"]);
        let attributes: Vec<&str> = relation["attributes"].as_array().into_iter().flatten().filter_map(|a| a.as_str()).collect();
        if !attributes.is_empty() {
            role = if role == "instrument" || role == "vocal" { attributes.join(", ") } else { format!("{role} ({})", attributes.join(", ")) };
        }
        match info.credits.iter_mut().find(|(r, _)| *r == role) {
            Some((_, people)) => {
                if !people.split(", ").any(|p| p == name) {
                    people.push_str(&format!(", {name}"));
                }
            }
            None => info.credits.push((role, name.to_owned())),
        }
    }

    Ok(Some(info))
}

fn biography(agent: &ureq::Agent, wikidata: &str, lang: &str) -> Result<Option<(String, String)>, String> {
    let sites = if lang == "en" { "enwiki".to_owned() } else { format!("{lang}wiki|enwiki") };
    let query = [("action", "wbgetentities"), ("ids", wikidata), ("props", "sitelinks"), ("sitefilter", sites.as_str()), ("format", "json")];
    let Some(found) = get(agent, "https://www.wikidata.org/w/api.php", &query)? else {
        return Ok(None);
    };
    let links = &found["entities"][wikidata]["sitelinks"];

    for lang in [lang, "en"] {
        let Some(title) = links[format!("{lang}wiki")]["title"].as_str() else {
            continue;
        };
        let host = format!("{lang}.wikipedia.org");
        let query = [("action", "query"), ("prop", "extracts"), ("exintro", "1"), ("explaintext", "1"), ("redirects", "1"), ("format", "json"), ("titles", title)];
        let Some(found) = get(agent, &format!("https://{host}/w/api.php"), &query)? else {
            continue;
        };
        let extract = found["query"]["pages"].as_object().into_iter().flat_map(|p| p.values()).find_map(|p| p["extract"].as_str());
        if let Some(bio) = extract.map(str::trim).filter(|b| !b.is_empty()) {
            return Ok(Some((bio.to_owned(), host)));
        }
    }
    Ok(None)
}

/// `mbid`: the tag MUSICBRAINZ_ALBUMARTISTID, if the song has one.
/// `lang`: the language in which the biography is wanted, e.g. `es`.
pub fn artist(name: &str, mbid: Option<&str>, lang: &str) -> Result<Option<ArtistInfo>, String> {
    let agent = agent();
    let id = match mbid.and_then(uuid) {
        Some(id) => id.to_owned(),
        None => {
            let query = format!("artist:{}", lucene(name));
            let Some(found) = musicbrainz(&agent, "/artist/", &[("query", &query), ("limit", "3")])? else {
                return Ok(None);
            };
            let best = found["artists"].as_array().into_iter().flatten().find(|a| a["score"].as_i64().unwrap_or(0) >= 90);
            match best.and_then(|a| a["id"].as_str()) {
                Some(id) => id.to_owned(),
                None => return Ok(None),
            }
        }
    };

    let Some(a) = musicbrainz(&agent, &format!("/artist/{id}"), &[("inc", "url-rels+genres")])? else {
        return Ok(None);
    };

    let mut info = ArtistInfo::default();
    let mut fact = |name: &str, value: String| {
        if !value.trim().is_empty() {
            info.facts.push((name.to_owned(), value));
        }
    };

    let kind = text(&a["type"]);
    let group = kind != "Person";
    let note = text(&a["disambiguation"]);
    fact("Kind", if note.is_empty() { kind } else { format!("{kind} · {note}") });
    let place = text(&a["begin-area"]["name"]);
    let area = text(&a["area"]["name"]);
    fact("From", if place.is_empty() || place == area { area } else { format!("{place}, {area}") });
    fact(if group { "Formed" } else { "Born" }, text(&a["life-span"]["begin"]));
    fact(if group { "Dissolved" } else { "Died" }, text(&a["life-span"]["end"]));
    fact("Genres", names(&a["genres"], 6));
    fact("MusicBrainz", format!("musicbrainz.org/artist/{id}"));

    let wikidata = a["relations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["type"] == "wikidata")
        .find_map(|r| r["url"]["resource"].as_str()?.rsplit('/').next());
    if let Some(wikidata) = wikidata {
        // the facts are worth showing even if Wikipedia is not there
        if let Ok(Some((bio, source))) = biography(&agent, wikidata, lang) {
            info.bio = bio;
            info.bio_source = source;
        }
    }

    Ok(Some(info))
}

/// The language of the user: `VENUS_LANG`, else what the system says.
pub fn language() -> String {
    ["VENUS_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(|v| v.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_lowercase())
        .find(|l| l.len() == 2)
        .unwrap_or_else(|| "en".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_servers() {
        assert_eq!(USER_AGENT, format!("venus/{} ( https://github.com/prietus/venus )", env!("CARGO_PKG_VERSION")));

        let url = "https://musicbrainz.org/ws/2/release";
        assert_eq!(parse(url, 200, "{\"a\":1}").unwrap().unwrap()["a"], 1);
        assert_eq!(parse(url, 404, "").unwrap(), None);
        assert_eq!(parse(url, 503, "").unwrap_err(), "musicbrainz.org is busy right now (HTTP status 503)");
        assert_eq!(parse(url, 500, "").unwrap_err(), "musicbrainz.org has a problem of its own (HTTP status 500)");
        assert_eq!(parse(url, 403, "").unwrap_err(), "musicbrainz.org: HTTP status 403");

        assert!(passing(503) && passing(500) && passing(429) && !passing(404) && !passing(403) && !passing(200));

        // longer each time, never less than the server asks for, and
        // not for ever
        let ms = |tries, asked: Option<u64>| patience(tries, asked.map(Duration::from_secs)).map(|d| d.as_millis());
        assert_eq!(ms(1, None), Some(1500));
        assert_eq!(ms(1, Some(1)), Some(1500));
        assert_eq!(ms(2, Some(4)), Some(4000));
        assert_eq!(ms(3, Some(3600)), Some(15000));
        assert_eq!(ms(5, None), Some(8000));
        assert_eq!(ms(6, None), None);
        assert_eq!(ms(0, None), None);
    }

    /// Asks the real MusicBrainz: `cargo test live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live() {
        let start = Instant::now();
        let found = album("Fleetwood Mac", "Rumours", None);
        println!("{:.1} s: {found:?}", start.elapsed().as_secs_f32());
        assert!(found.is_ok_and(|album| album.is_some_and(|album| !album.facts.is_empty())));
    }

    #[test]
    fn helpers() {
        assert_eq!(plain_album("Crises (2013 Remaster)"), "Crises");
        assert_eq!(plain_album("(What's the Story) Morning Glory?"), "(What's the Story) Morning Glory?");
        assert_eq!(lucene("a \"b\""), "\"a \\\"b\\\"\"");
        assert_eq!(uuid("561d854a-6a28-4aa7-8c99-323e6ce46c2a, x"), Some("561d854a-6a28-4aa7-8c99-323e6ce46c2a"));
        assert_eq!(uuid("nope"), None);
        let genres: Value = serde_json::from_str(r#"[{"name":"rock","count":2},{"name":"jazz","count":9}]"#).unwrap();
        assert_eq!(names(&genres, 5), "jazz, rock");
    }
}
