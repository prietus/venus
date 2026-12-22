//! What Tidal and Qobuz know about an album, an artist and a track.
//! venus has no account there: MPD has, and tells with its commands
//! `tidalinfo` and `qobuzinfo` (see prietus/mpd-streaming).

use crate::meta::{AlbumInfo, ArtistInfo};
use crate::model::{Service, fmt_audio, fmt_time};
use crate::mpd::quote;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Album,
    Artist,
    Track,
    /// Only Tidal has them.
    Lyrics,
}

impl Kind {
    /// `id`: of the album or the artist; a track may be its URI.
    pub fn command(self, service: Service, id: &str) -> String {
        let verb = verb(service);
        let kind = match self {
            Kind::Album => "album",
            Kind::Artist => "artist",
            Kind::Track => "track",
            Kind::Lyrics => "lyrics",
        };
        format!("{verb} {kind} {}", quote(id))
    }
}

/// The command of MPD which tells what this service knows.
pub fn verb(service: Service) -> &'static str {
    match service {
        Service::Tidal => "tidalinfo",
        Service::Qobuz => "qobuzinfo",
    }
}

/// How Tidal calls its qualities.
fn quality(name: &str) -> &str {
    match name {
        "HI_RES_LOSSLESS" | "HI_RES" => "Better than CD quality",
        "LOSSLESS" => "CD quality",
        "HIGH" => "AAC, 320 kbit/s",
        "LOW" => "AAC, 96 kbit/s",
        other => other,
    }
}

/// `TiVo, in Tidal`.
fn credit(source: &str, service: Service) -> String {
    match source {
        "" => service.name().to_owned(),
        source => format!("{source}, in {}", service.name()),
    }
}

/// What tells nothing about who did what.
const VAGUE_ROLES: [&str; 3] = ["associated performer", "main artist", "mainartist"];

fn all<'a>(pairs: &'a [(String, String)], name: &'a str) -> impl Iterator<Item = &'a str> {
    pairs.iter().filter(move |(k, _)| k == name).map(|(_, v)| v.as_str())
}

fn one<'a>(pairs: &'a [(String, String)], name: &str) -> &'a str {
    pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
}

fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn count(n: &str, thing: &str) -> String {
    match n {
        "" => String::new(),
        "1" => format!("1 {thing}"),
        _ => format!("{n} {thing}s"),
    }
}

/// Reads the response of `tidalinfo album` or `qobuzinfo album`.
pub fn album(service: Service, pairs: &[(String, String)]) -> AlbumInfo {
    let mut info = AlbumInfo::default();
    let mut fact = |name: &str, value: String| {
        if !value.trim().is_empty() {
            info.facts.push((name.to_owned(), value));
        }
    };

    fact("Type", capitalized(one(pairs, "type")));
    fact("First out", one(pairs, "date").to_owned());
    fact("Label", one(pairs, "label").to_owned());
    fact("Genre", one(pairs, "genre").to_owned());

    let discs = one(pairs, "discs");
    let mut size = count(one(pairs, "tracks"), "track");
    if !size.is_empty() && !matches!(discs, "" | "1") {
        size.push_str(&format!(" on {discs} discs"));
    }
    if let Ok(seconds) = one(pairs, "duration").parse::<f32>() {
        size.push_str(&format!("{}{}", if size.is_empty() { "" } else { " · " }, fmt_time(seconds)));
    }
    fact("Size", size);

    // Qobuz tells the format, Tidal the name of a quality
    let audio = fmt_audio(one(pairs, "audio"));
    fact("Best quality", if audio.is_empty() { quality(one(pairs, "quality")).to_owned() } else { audio });
    fact("Awards", all(pairs, "award").collect::<Vec<_>>().join(", "));
    for booklet in all(pairs, "booklet") {
        fact("Booklet", booklet.to_owned());
    }
    fact("Barcode", one(pairs, "upc").to_owned());
    fact("Copyright", one(pairs, "copyright").to_owned());

    info.review = all(pairs, "description").map(str::to_owned).collect();
    info.source = credit(one(pairs, "source"), service);
    let label_id = one(pairs, "QOBUZ_LABELID");
    if service == Service::Qobuz && !label_id.is_empty() && label_id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        info.label = Some((one(pairs, "label").to_owned(), label_id.to_owned()));
    }
    // only what a viewer can be given without a second thought
    info.booklets = all(pairs, "booklet").filter(|url| url.starts_with("https://")).map(str::to_owned).collect();
    info
}

/// Reads the response of `tidalinfo artist` or `qobuzinfo artist`.
pub fn artist(service: Service, pairs: &[(String, String)]) -> ArtistInfo {
    let mut info = ArtistInfo::default();
    let releases = count(one(pairs, "albums"), "release");
    if !releases.is_empty() {
        info.facts.push((format!("In {}", service.name()), releases));
    }

    info.bio = all(pairs, "biography").collect::<Vec<_>>().join("\n");
    info.bio_source = credit(one(pairs, "source"), service);
    info.similar = all(pairs, "similar").map(str::to_owned).collect();
    info
}

/// Reads the response of `tidalinfo track` or `qobuzinfo track`: who did what, as role and
/// names, like the credits of [`AlbumInfo`].
pub fn credits(pairs: &[(String, String)]) -> Vec<(String, String)> {
    let mut credits: Vec<(String, String)> = Vec::new();
    let mut add = |role: &str, name: &str| match credits.iter_mut().find(|(r, _)| r.eq_ignore_ascii_case(role)) {
        Some((_, people)) => {
            if !people.split(", ").any(|p| p == name) {
                people.push_str(&format!(", {name}"));
            }
        }
        None => credits.push((role.to_owned(), name.to_owned())),
    };

    // a performer is followed by its roles
    let mut people: Vec<(&str, Vec<&str>)> = Vec::new();
    for (key, value) in pairs {
        match key.as_str() {
            "performer" => people.push((value, Vec::new())),
            "role" => {
                if let Some((_, roles)) = people.last_mut() {
                    roles.push(value);
                }
            }
            _ => {}
        }
    }

    for (name, roles) in people {
        let said: Vec<&str> = roles.iter().copied().filter(|r| !VAGUE_ROLES.contains(&r.to_lowercase().as_str())).collect();
        if said.is_empty() {
            add("Performer", name);
        }
        for role in said {
            add(role, name);
        }
    }
    credits
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(lines: &[&str]) -> Vec<(String, String)> {
        lines.iter().map(|l| l.split_once(": ").unwrap()).map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    fn fact<'a>(facts: &'a [(String, String)], name: &str) -> &'a str {
        facts.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str()).unwrap_or("")
    }

    #[test]
    fn commands() {
        assert_eq!(Kind::Album.command(Service::Qobuz, "0886444350747"), "qobuzinfo album \"0886444350747\"");
        assert_eq!(Kind::Artist.command(Service::Qobuz, "6760"), "qobuzinfo artist \"6760\"");
        assert_eq!(Kind::Track.command(Service::Qobuz, "qobuz://track/1"), "qobuzinfo track \"qobuz://track/1\"");
        assert_eq!(Kind::Album.command(Service::Tidal, "655910"), "tidalinfo album \"655910\"");
        assert_eq!(Kind::Lyrics.command(Service::Tidal, "tidal://track/1"), "tidalinfo lyrics \"tidal://track/1\"");
    }

    #[test]
    fn an_album() {
        let info = album(Service::Qobuz, &pairs(&[
            "title: Kind of Blue (Mono)",
            "artist: Miles Davis",
            "QOBUZ_ARTISTID: 6760",
            "label: Columbia/Legacy",
            "genre: Jazz",
            "date: 1959-08-17",
            "type: album",
            "tracks: 5",
            "discs: 1",
            "duration: 2729",
            "audio: 96000:24:2",
            "upc: 0886444350747",
            "copyright: Originally released 1959.",
            "award: Qobuzissime",
            "award: Ideal Discography",
            "booklet: https://static.qobuz.com/goodies/06/000071160.pdf",
            "language: en",
            "description: The first paragraph.",
            "description: The second one.",
        ]));
        assert_eq!(fact(&info.facts, "Type"), "Album");
        assert_eq!(fact(&info.facts, "First out"), "1959-08-17");
        assert_eq!(fact(&info.facts, "Label"), "Columbia/Legacy");
        assert_eq!(fact(&info.facts, "Size"), "5 tracks · 45:29");
        assert_eq!(fact(&info.facts, "Best quality"), "96 kHz · 24 bit");
        assert_eq!(fact(&info.facts, "Awards"), "Qobuzissime, Ideal Discography");
        assert_eq!(fact(&info.facts, "Booklet"), "https://static.qobuz.com/goodies/06/000071160.pdf");
        assert_eq!(fact(&info.facts, "Barcode"), "0886444350747");
        assert_eq!(info.review, ["The first paragraph.", "The second one."]);
        assert_eq!(info.source, "Qobuz");
        assert!(info.credits.is_empty());
        // an MPD which does not tell the id of the label
        assert_eq!(info.label, None);
        assert_eq!(info.booklets, ["https://static.qobuz.com/goodies/06/000071160.pdf"]);

        let labelled = album(Service::Qobuz, &pairs(&[
            "label: Columbia",
            "QOBUZ_LABELID: 4592",
            "booklet: file:///etc/passwd",
            "booklet: https://static.qobuz.com/goodies/28/000129082.pdf",
        ]));
        assert_eq!(labelled.label, Some(("Columbia".to_owned(), "4592".to_owned())));
        // only addresses of the web are given to a viewer
        assert_eq!(labelled.booklets, ["https://static.qobuz.com/goodies/28/000129082.pdf"]);
        assert_eq!(album(Service::Qobuz, &pairs(&["label: X", "QOBUZ_LABELID: ../Albums"])).label, None);
        assert_eq!(album(Service::Tidal, &pairs(&["label: X", "QOBUZ_LABELID: 1"])).label, None);

        let boxed = album(Service::Qobuz, &pairs(&["type: boxset", "tracks: 38", "discs: 5", "duration: 19975"]));
        assert_eq!(fact(&boxed.facts, "Size"), "38 tracks on 5 discs · 5:32:55");
        assert_eq!(boxed.facts.len(), 2);
        assert!(boxed.review.is_empty());

        assert_eq!(fact(&album(Service::Qobuz, &pairs(&["tracks: 1"])).facts, "Size"), "1 track");
        assert!(album(Service::Qobuz, &[]).facts.is_empty());
    }

    #[test]
    fn an_album_of_tidal() {
        let info = album(Service::Tidal, &pairs(&[
            "title: Kind Of Blue",
            "artist: Miles Davis",
            "TIDAL_ARTISTID: 55",
            "date: 1959-08-17",
            "type: album",
            "tracks: 5",
            "discs: 1",
            "duration: 2726",
            "quality: HI_RES_LOSSLESS",
            "upc: 5099749522428",
            "copyright: Originally released 1959",
            "source: TiVo",
            "description: It towers above its peers.",
        ]));
        assert_eq!(fact(&info.facts, "Type"), "Album");
        assert_eq!(fact(&info.facts, "Size"), "5 tracks · 45:26");
        assert_eq!(fact(&info.facts, "Best quality"), "Better than CD quality");
        assert_eq!(fact(&info.facts, "Label"), "");
        assert_eq!(info.review, ["It towers above its peers."]);
        assert_eq!(info.source, "TiVo, in Tidal");

        assert_eq!(fact(&album(Service::Tidal, &pairs(&["quality: LOSSLESS"])).facts, "Best quality"), "CD quality");
        assert_eq!(fact(&album(Service::Tidal, &pairs(&["quality: SOMETHING_NEW"])).facts, "Best quality"), "SOMETHING_NEW");
        assert_eq!(album(Service::Tidal, &[]).source, "Tidal");
    }

    #[test]
    fn an_artist() {
        let info = artist(Service::Qobuz, &pairs(&[
            "name: Miles Davis",
            "albums: 5902",
            "image: https://static.qobuz.com/images/artists/covers/large/33.jpg",
            "language: es",
            "source: Rovi",
            "biography: Una carrera de 50 años.",
            "biography: © TiVo",
            "similar: Sonny Rollins",
            "QOBUZ_ARTISTID: 35032",
            "similar: John Coltrane",
            "QOBUZ_ARTISTID: 26028",
        ]));
        assert_eq!(info.facts, [("In Qobuz".to_owned(), "5902 releases".to_owned())]);
        assert_eq!(info.bio, "Una carrera de 50 años.\n© TiVo");
        assert_eq!(info.bio_source, "Rovi, in Qobuz");
        assert_eq!(info.similar, ["Sonny Rollins", "John Coltrane"]);

        let bare = artist(Service::Qobuz, &pairs(&["name: Nobody"]));
        assert!(bare.facts.is_empty() && bare.bio.is_empty() && bare.similar.is_empty());

        let tidal = artist(Service::Tidal, &pairs(&["name: Lou Reed", "source: TiVo", "biography: One.", "similar: John Cale", "TIDAL_ARTISTID: 9"]));
        assert!(tidal.facts.is_empty());
        assert_eq!((tidal.bio.as_str(), tidal.bio_source.as_str()), ("One.", "TiVo, in Tidal"));
        assert_eq!(tidal.similar, ["John Cale"]);
    }

    #[test]
    fn who_did_what() {
        let found = credits(&pairs(&[
            "title: So What",
            "role: nobody yet",
            "performer: Miles Davis",
            "role: Associated Performer",
            "role: Composer",
            "role: Main Artist",
            "role: Trumpet",
            "performer: Jimmy Cobb",
            "role: Drums",
            "performer: Freddie Hubbard",
            "role: trumpet",
            "performer: Berliner Philharmoniker",
            "performer: Somebody",
            "role: MainArtist",
            "performer: Miles Davis",
            "role: Trumpet",
        ]));
        assert_eq!(
            found,
            [
                ("Composer".to_owned(), "Miles Davis".to_owned()),
                ("Trumpet".to_owned(), "Miles Davis, Freddie Hubbard".to_owned()),
                ("Drums".to_owned(), "Jimmy Cobb".to_owned()),
                ("Performer".to_owned(), "Berliner Philharmoniker, Somebody".to_owned()),
            ]
        );
        assert!(credits(&[]).is_empty());
    }
}
