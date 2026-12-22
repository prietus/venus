//! What MPD tells us, as data.

use std::time::Instant;

use crate::mpd::{all_of, filter_str, quote, term};

pub type Pairs = Vec<(String, String)>;

/// What to look for.  `any` is free text; the other fields narrow it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Query {
    pub any: String,
    pub artist: String,
    pub album: String,
    pub title: String,
    pub genre: String,
    pub date: String,
    pub scope: Scope,
}

/// Where to search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    #[default]
    All,
    Local,
    Tidal,
    Qobuz,
}

impl Scope {
    /// Where one can search, with these services.
    pub fn choices(services: &[Service]) -> Vec<Scope> {
        let mut out = vec![Scope::All, Scope::Local];
        out.extend(services.iter().map(|s| Scope::of(*s)));
        out
    }

    pub fn of(service: Service) -> Scope {
        match service {
            Service::Tidal => Scope::Tidal,
            Service::Qobuz => Scope::Qobuz,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Scope::All => "everywhere",
            Scope::Local => "local music",
            Scope::Tidal => "Tidal",
            Scope::Qobuz => "Qobuz",
        }
    }

    pub fn allows(self, source: Source) -> bool {
        match self {
            Scope::All => true,
            Scope::Local => source == Source::Local,
            Scope::Tidal => source.service() == Some(Service::Tidal),
            Scope::Qobuz => source.service() == Some(Service::Qobuz),
        }
    }
}

/// A streaming service whose catalog MPD shows next to the local
/// music.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Service {
    Tidal,
    Qobuz,
}

impl Service {
    pub const ALL: [Service; 2] = [Service::Tidal, Service::Qobuz];

    pub fn name(self) -> &'static str {
        match self {
            Service::Tidal => "Tidal",
            Service::Qobuz => "Qobuz",
        }
    }

    /// The service which this song is played from.
    pub fn of_uri(uri: &str) -> Option<Service> {
        Service::ALL.into_iter().find(|s| uri.starts_with(s.scheme()))
    }

    /// How the URIs of its songs begin.  MPD tells the ones it plays
    /// (`urlhandlers`): those of the plugins which are configured.
    pub fn scheme(self) -> &'static str {
        match self {
            Service::Tidal => "tidal://",
            Service::Qobuz => "qobuz://",
        }
    }

    /// How the commands of MPD about it begin, e.g. `tidalfavorite`.
    pub fn command(self) -> &'static str {
        match self {
            Service::Tidal => "tidal",
            Service::Qobuz => "qobuz",
        }
    }

    /// The stored playlist which the plugin of MPD maps to the
    /// user's favorite tracks.
    pub fn favorites(self) -> &'static str {
        match self {
            Service::Tidal => "Tidal Favorites",
            Service::Qobuz => "Qobuz Favorites",
        }
    }

    /// How the names of the stored playlists begin which are the
    /// user's playlists there.
    pub fn playlist_prefix(self) -> &'static str {
        match self {
            Service::Tidal => "Tidal: ",
            Service::Qobuz => "Qobuz: ",
        }
    }

    /// The directory which contains all of these is its library.
    pub fn marks(self) -> [&'static str; 3] {
        match self {
            Service::Tidal => ["Albums", "Artists", "Mixes"],
            Service::Qobuz => ["Albums", "Artists", "Discover"],
        }
    }
}

/// What this MPD has besides the local music, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Caps {
    /// The directory of the library of Tidal with a trailing slash
    /// (or empty if it is the root), if it was found.
    pub tidal: Option<String>,
    /// The same for Qobuz.
    pub qobuz: Option<String>,
    /// Does MPD know the ids of Tidal's albums and artists?
    pub ids: bool,
    /// Does it know the ids of Qobuz's?
    pub qobuz_ids: bool,
    /// Does it tell what Tidal knows about an album, an artist and a
    /// track, and the lyrics (the command `tidalinfo`)?
    pub tidal_info: bool,
    /// The same for Qobuz (`qobuzinfo`), but lyrics.
    pub qobuz_info: bool,
    /// Does it write down what it plays (the command `history`)?
    pub history: bool,
}

/// The comments by which the Qobuz plugin marks its songs.
const QOBUZ_COMMENTS: [&str; 2] = ["QOBUZ", "QOBUZ HI-RES"];

impl Caps {
    /// Does MPD tell what this service knows (see [`crate::streaming`])?
    pub fn info(&self, service: Service) -> bool {
        match service {
            Service::Tidal => self.tidal_info,
            Service::Qobuz => self.qobuz_info,
        }
    }

    pub fn prefix(&self, service: Service) -> Option<&str> {
        match service {
            Service::Tidal => self.tidal.as_deref(),
            Service::Qobuz => self.qobuz.as_deref(),
        }
    }

    /// The part of a filter which makes MPD ask only this service:
    /// its directory.  `None` if that is unknown, or if it is all
    /// there is.
    fn inside(&self, service: Service) -> Option<String> {
        let dir = self.prefix(service)?.trim_end_matches('/');
        (!dir.is_empty()).then(|| format!("(base {})", filter_str(dir)))
    }

    /// The parts of a filter which leave only the local music.
    fn local(&self) -> Vec<String> {
        let mut terms = Vec::new();
        if self.ids {
            terms.push(term(ALBUM_ID, "==", ""));
        }
        if self.qobuz_ids {
            // MPD does not even ask Qobuz then
            terms.push(term(QOBUZ_ALBUM_ID, "==", ""));
        } else if self.qobuz.is_some() {
            // what is from Qobuz has no id here, but says so
            terms.extend(QOBUZ_COMMENTS.iter().map(|c| term("comment", "!=", c)));
        }
        terms
    }

    /// The groups to add to a `list album` command so that its
    /// response tells the albums of Tidal and of Qobuz apart.
    pub fn album_groups(&self) -> String {
        let mut groups = String::new();
        if self.ids {
            groups.push_str(" group tidal_albumid");
        }
        if self.qobuz_ids {
            groups.push_str(" group qobuz_albumid");
        }
        if self.ids || self.qobuz_ids {
            groups.push_str(" group comment");
        }
        groups
    }

    /// The same for the artists in the response of `list albumartist`.
    pub fn artist_groups(&self) -> &'static str {
        if self.ids { " group tidal_artistid" } else { "" }
    }

    /// The parts of a filter which leave only what is there; `None`
    /// if this MPD can not be asked for that, and gives everything.
    pub fn scope(&self, scope: Scope) -> Option<Vec<String>> {
        match scope {
            Scope::All => Some(Vec::new()),
            // an MPD which does not know the ids has nothing which
            // tells its songs apart
            Scope::Local => (self.ids || self.qobuz_ids).then(|| self.local()),
            Scope::Tidal => {
                let mut terms: Vec<String> = self.inside(Service::Tidal).into_iter().collect();
                if self.ids {
                    terms.push(term(ALBUM_ID, "!=", ""));
                }
                (self.ids || self.tidal.is_some()).then_some(terms)
            }
            Scope::Qobuz => {
                let mut terms: Vec<String> = self.inside(Service::Qobuz).into_iter().collect();
                if self.qobuz_ids {
                    terms.push(term(QOBUZ_ALBUM_ID, "!=", ""));
                }
                (self.qobuz_ids || self.qobuz.is_some()).then_some(terms)
            }
        }
    }
}

/// A filter of these parts (empty values are left out) and of the scope.
fn expression(parts: &[(&str, &str, &str)], scope: Vec<String>) -> String {
    let mut terms: Vec<String> =
        parts.iter().filter(|(_, _, value)| !value.is_empty()).map(|(tag, op, value)| term(tag, op, value)).collect();
    terms.extend(scope);
    all_of(&terms)
}

impl Query {
    pub const FIELDS: [&'static str; 6] = ["Any", "Artist", "Album", "Title", "Genre", "Year"];

    pub fn words(any: &str) -> Query {
        Query { any: any.trim().to_owned(), ..Query::default() }
    }

    pub fn field(&self, index: usize) -> &String {
        [&self.any, &self.artist, &self.album, &self.title, &self.genre, &self.date][index]
    }

    pub fn field_mut(&mut self, index: usize) -> &mut String {
        [&mut self.any, &mut self.artist, &mut self.album, &mut self.title, &mut self.genre, &mut self.date][index]
    }

    pub fn is_empty(&self) -> bool {
        (0..Self::FIELDS.len()).all(|i| self.field(i).trim().is_empty())
    }

    /// Is this more than free text?
    pub fn advanced(&self) -> bool {
        (1..Self::FIELDS.len()).any(|i| !self.field(i).trim().is_empty())
    }

    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if !self.any.is_empty() {
            parts.push(self.any.clone());
        }
        for i in 1..Self::FIELDS.len() {
            if !self.field(i).is_empty() {
                parts.push(format!("{}: {}", Self::FIELDS[i].to_lowercase(), self.field(i)));
            }
        }
        if self.scope != Scope::All {
            parts.push(format!("in {}", self.scope.label()));
        }
        parts.join(" · ")
    }

    /// The parts of a filter for the place to search in.  An MPD
    /// which can not search in one place only searches everywhere.
    fn scope(&self, caps: &Caps) -> Vec<String> {
        caps.scope(self.scope).unwrap_or_default()
    }

    /// The songs.  `search` ignores case.
    pub fn songs_command(&self, limit: usize, caps: &Caps) -> String {
        let expression = expression(
            &[
                ("any", "contains", self.any.trim()),
                ("artist", "contains", self.artist.trim()),
                ("album", "contains", self.album.trim()),
                ("title", "contains", self.title.trim()),
                ("genre", "contains", self.genre.trim()),
                ("date", "starts_with", self.date.trim()),
            ],
            self.scope(caps),
        );
        format!("search {expression} window 0:{limit}")
    }

    /// The albums whose title (and artist) match; `None` if this
    /// query says nothing about albums.
    pub fn albums_command(&self, caps: &Caps) -> Option<String> {
        if !self.title.trim().is_empty() || !self.genre.trim().is_empty() || !self.date.trim().is_empty() {
            return None;
        }
        let album = if self.album.trim().is_empty() { self.any.trim() } else { self.album.trim() };
        if album.is_empty() && self.artist.trim().is_empty() {
            return None;
        }
        let expression = expression(&[("album", "contains_ci", album), ("albumartist", "contains_ci", self.artist.trim())], self.scope(caps));
        Some(format!("list album {expression} group albumartist group date"))
    }

    pub fn artists_command(&self, caps: &Caps) -> Option<String> {
        if self.advanced() && (self.artist.trim().is_empty() || !self.album.trim().is_empty() || !self.title.trim().is_empty()) {
            return None;
        }
        let name = if self.artist.trim().is_empty() { self.any.trim() } else { self.artist.trim() };
        (!name.is_empty()).then(|| format!("list albumartist {}", expression(&[("albumartist", "contains_ci", name)], self.scope(caps))))
    }
}

/// A list which can be shown.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    /// The top of MPD's database.
    Root,
    Queue,
    /// A directory of MPD's database.
    Dir(String),
    Playlists,
    Playlist(String),
    /// A command whose response is a list of albums.
    Albums(String),
    Album { artist: String, album: String, edition: Edition },
    /// A command whose response is a list of album artists.
    Artists(String),
    /// `id`: what Tidal calls this artist, or empty if that is unknown.
    Artist { name: String, id: String },
    /// The searches of this session.
    Searches,
    /// Albums, artists and songs.
    Search(Query),
}

impl Node {
    pub fn all_albums() -> Node {
        Node::Albums("list album group albumartist group date".to_owned())
    }

    pub fn all_artists() -> Node {
        Node::Artists("list albumartist".to_owned())
    }

    /// The command which finds (or, with `findadd`, queues) the songs
    /// of an album.
    pub fn album_command(verb: &str, artist: &str, album: &str, edition: &Edition, caps: &Caps) -> String {
        // an MPD which does not know the ids can not tell them apart
        let edition = match edition {
            Edition::Tidal(_) if !caps.ids => &Edition::Any,
            Edition::Local if !caps.ids && !caps.qobuz_ids => &Edition::Any,
            edition => edition,
        };

        let mut terms = Vec::new();
        match edition {
            // the id says it all
            Edition::Tidal(id) => {
                terms.push(term(ALBUM_ID, "==", id));
                terms.extend(caps.inside(Service::Tidal));
            }
            Edition::Qobuz(id) if caps.qobuz_ids && !id.is_empty() => {
                terms.push(term(QOBUZ_ALBUM_ID, "==", id));
                terms.extend(caps.inside(Service::Qobuz));
            }
            _ => {
                terms.push(term("album", "==", album));
                if !artist.is_empty() {
                    terms.push(term("albumartist", "==", artist));
                }
                match edition {
                    Edition::Local => terms.extend(caps.local()),
                    Edition::Qobuz(_) => terms.extend(caps.inside(Service::Qobuz)),
                    _ => {}
                }
            }
        }
        format!("{verb} {}", all_of(&terms))
    }
}

/// The tags which the Tidal plugin adds to its songs: the ids of the
/// album and of each artist.  MPD without them refuses these names.
pub const ALBUM_ID: &str = "TIDAL_ALBUMID";
pub const ARTIST_ID: &str = "TIDAL_ARTISTID";

/// The same of the Qobuz plugin: the ids of the album and of its main
/// artist.
pub const QOBUZ_ALBUM_ID: &str = "QOBUZ_ALBUMID";
pub const QOBUZ_ARTIST_ID: &str = "QOBUZ_ARTISTID";

/// Which of the albums with the same title and artist.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Edition {
    /// All of them, because MPD does not tell them apart.
    #[default]
    Any,
    /// The one among the local music.
    Local,
    /// The album with this id in Tidal.
    Tidal(String),
    /// The album with this id in Qobuz.  The id is empty with an MPD
    /// which does not tell it: then the album is known by its title
    /// and artist only.
    Qobuz(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Local,
    Tidal,
    TidalHiRes,
    Qobuz,
    QobuzHiRes,
}

impl Source {
    /// What the plugins of MPD write in the comment of their songs.
    pub fn of_comment(comment: &str) -> Source {
        match comment {
            "TIDAL" => Source::Tidal,
            "TIDAL HI-RES" => Source::TidalHiRes,
            "QOBUZ" => Source::Qobuz,
            "QOBUZ HI-RES" => Source::QobuzHiRes,
            _ => Source::Local,
        }
    }

    pub fn service(self) -> Option<Service> {
        match self {
            Source::Local => None,
            Source::Tidal | Source::TidalHiRes => Some(Service::Tidal),
            Source::Qobuz | Source::QobuzHiRes => Some(Service::Qobuz),
        }
    }

    /// Better than CD quality?
    pub fn hires(self) -> bool {
        matches!(self, Source::TidalHiRes | Source::QobuzHiRes)
    }

    /// `Tidal`, `Qobuz` or `Local`.
    pub fn name(self) -> &'static str {
        self.service().map_or("Local", Service::name)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Song {
    pub uri: String,
    pub title: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub track: Option<u32>,
    pub disc: Option<u32>,
    pub date: String,
    pub duration: Option<f32>,
    pub comment: String,
    pub format: String,
    /// Only in the queue.
    pub id: Option<u32>,
    /// Each of the artists in `artist`.
    pub artists: Vec<String>,
    /// What Tidal calls the album, or empty.
    pub album_id: String,
    /// What Tidal calls the artists, in the order of `artists`.
    pub artist_ids: Vec<String>,
    /// What Qobuz calls the album and its main artist, or empty.
    pub qobuz_album_id: String,
    pub qobuz_artist_id: String,
    /// Everything else MPD says about it, e.g. `Genre` or `Label`.
    pub tags: Vec<(String, String)>,
}

impl Song {
    fn set(&mut self, key: &str, value: &str) {
        fn append(dest: &mut String, value: &str) {
            if !dest.is_empty() {
                dest.push_str(", ");
            }
            dest.push_str(value);
        }

        fn number(value: &str) -> Option<u32> {
            value.split('/').next()?.trim().parse().ok()
        }

        match key {
            "Title" if self.title.is_empty() => self.title = value.to_owned(),
            "Name" if self.name.is_empty() => self.name = value.to_owned(),
            "Artist" => {
                append(&mut self.artist, value);
                self.artists.push(value.to_owned());
            }
            ALBUM_ID => self.album_id = value.to_owned(),
            ARTIST_ID => self.artist_ids.push(value.to_owned()),
            QOBUZ_ALBUM_ID => self.qobuz_album_id = value.to_owned(),
            QOBUZ_ARTIST_ID => self.qobuz_artist_id = value.to_owned(),
            "Album" if self.album.is_empty() => self.album = value.to_owned(),
            "AlbumArtist" => append(&mut self.album_artist, value),
            "Track" => self.track = number(value),
            "Disc" => self.disc = number(value),
            "Date" if self.date.is_empty() => self.date = value.to_owned(),
            "duration" => self.duration = value.parse().ok(),
            "Time" => {
                if self.duration.is_none() {
                    self.duration = value.parse().ok();
                }
            }
            "Comment" if self.comment.is_empty() => self.comment = value.to_owned(),
            "Format" => self.format = value.to_owned(),
            "Id" => self.id = value.parse().ok(),
            "Pos" | "Title" | "Name" | "Album" | "Date" | "Comment" => {}
            _ => match self.tags.iter_mut().find(|(k, _)| k == key) {
                Some((_, old)) => append(old, value),
                None => self.tags.push((key.to_owned(), value.to_owned())),
            },
        }
    }

    pub fn tag(&self, key: &str) -> Option<&str> {
        self.tags.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn title(&self) -> &str {
        if !self.title.is_empty() {
            &self.title
        } else if !self.name.is_empty() {
            &self.name
        } else {
            self.uri.rsplit('/').next().unwrap_or(&self.uri)
        }
    }

    /// The artist of the album, or of the song if that is unknown.
    pub fn main_artist(&self) -> &str {
        if !self.album_artist.is_empty() {
            &self.album_artist
        } else if let Some(first) = self.artists.first() {
            first
        } else {
            self.artist.split(", ").next().unwrap_or_default()
        }
    }

    /// What Tidal calls [`Song::main_artist`], or empty if that is unknown.
    pub fn main_artist_id(&self) -> &str {
        if self.artists.len() != self.artist_ids.len() {
            return "";
        }
        let name = self.main_artist();
        self.artists.iter().position(|a| a == name).map_or("", |i| &self.artist_ids[i])
    }

    /// `ids`: does MPD tell which albums are from Tidal?
    /// The service this song is from, with what it calls the album
    /// and its main artist; either is empty if MPD does not tell.
    pub fn ids(&self) -> Option<(Service, &str, &str)> {
        match self.source().service()? {
            Service::Tidal => Some((Service::Tidal, &self.album_id, self.main_artist_id())),
            Service::Qobuz => Some((Service::Qobuz, &self.qobuz_album_id, &self.qobuz_artist_id)),
        }
    }

    pub fn edition(&self, ids: bool) -> Edition {
        if !self.album_id.is_empty() {
            Edition::Tidal(self.album_id.clone())
        } else if self.source().service() == Some(Service::Qobuz) {
            Edition::Qobuz(self.qobuz_album_id.clone())
        } else if ids && self.source() == Source::Local {
            Edition::Local
        } else {
            Edition::Any
        }
    }

    pub fn source(&self) -> Source {
        match Source::of_comment(&self.comment) {
            // a song in the queue which MPD knows nothing about yet
            Source::Local => Service::ALL
                .into_iter()
                .find(|s| self.uri.starts_with(s.scheme()))
                .map_or(Source::Local, |s| if s == Service::Tidal { Source::Tidal } else { Source::Qobuz }),
            source => source,
        }
    }

    pub fn tidal_id(&self) -> Option<&str> {
        self.uri
            .strip_prefix("tidal://track/")
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
    }

    /// Songs with the same key have the same cover.
    pub fn cover_key(&self) -> String {
        if self.album.is_empty() {
            return self.uri.clone();
        }
        if !self.album_id.is_empty() {
            return format!("tidal\u{1f}{}", self.album_id);
        }
        if !self.qobuz_album_id.is_empty() {
            return format!("qobuz\u{1f}{}", self.qobuz_album_id);
        }

        let artist = if self.album_artist.is_empty() { &self.artist } else { &self.album_artist };
        if self.uri.contains("://") {
            format!("{artist}\u{1f}{}", self.album)
        } else {
            // local albums with the same name may be different releases
            let dir = self.uri.rsplit_once('/').map_or("", |(dir, _)| dir);
            format!("{dir}\u{1f}{}", self.album)
        }
    }

    /// Does the text of any tag contain all of these (lower case) words?
    pub fn matches(&self, words: &[String]) -> bool {
        words.iter().all(|w| {
            [&self.title, &self.name, &self.artist, &self.album, &self.album_artist, &self.uri]
                .iter()
                .any(|t| t.to_lowercase().contains(w))
        })
    }
}

#[derive(Clone, Debug)]
pub enum Entry {
    /// `note` is shown dimmed at the right, e.g. the year of an album;
    /// `badge` marks what is known to be from Tidal.
    Node { node: Node, label: String, note: String, badge: Source },
    Song(Song),
    /// A line which separates groups; the cursor skips it.
    Header(String),
}

impl Entry {
    pub fn node(node: Node, label: impl Into<String>) -> Entry {
        Entry::Node { node, label: label.into(), note: String::new(), badge: Source::Local }
    }

    pub fn song(&self) -> Option<&Song> {
        match self {
            Entry::Song(song) => Some(song),
            _ => None,
        }
    }

    pub fn is_header(&self) -> bool {
        matches!(self, Entry::Header(_))
    }

    pub fn matches(&self, words: &[String]) -> bool {
        match self {
            Entry::Song(song) => song.matches(words),
            Entry::Node { label, note, .. } => {
                let text = format!("{label} {note}").to_lowercase();
                words.iter().all(|w| text.contains(w))
            }
            Entry::Header(_) => false,
        }
    }
}

fn label_of(path: &str, parent: &str) -> String {
    if !parent.is_empty() {
        if let Some(rest) = path.strip_prefix(parent).and_then(|r| r.strip_prefix('/')) {
            return rest.to_owned();
        }
    }
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// Parses the response of `lsinfo`, `playlistinfo`, `search` etc.
pub fn parse_entries(pairs: &Pairs, parent: &str) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut song: Option<Song> = None;

    for (key, value) in pairs {
        match key.as_str() {
            "file" => {
                out.extend(song.take().map(Entry::Song));
                song = Some(Song { uri: value.clone(), ..Song::default() });
            }
            "directory" => {
                out.extend(song.take().map(Entry::Song));
                out.push(Entry::node(Node::Dir(value.clone()), label_of(value, parent)));
            }
            "playlist" => out.extend(song.take().map(Entry::Song)),
            _ => {
                if let Some(song) = song.as_mut() {
                    song.set(key, value);
                }
            }
        }
    }

    out.extend(song.map(Entry::Song));
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlbumRef {
    pub artist: String,
    pub album: String,
    pub date: String,
    pub edition: Edition,
    pub source: Source,
}

impl AlbumRef {
    pub fn of(song: &Song, ids: bool) -> AlbumRef {
        AlbumRef {
            artist: song.main_artist().to_owned(),
            album: song.album.clone(),
            date: song.date.clone(),
            edition: song.edition(ids),
            source: song.source(),
        }
    }

    pub fn node(&self) -> Node {
        Node::Album { artist: self.artist.clone(), album: self.album.clone(), edition: self.edition.clone() }
    }

    /// May these be the same album?
    pub fn is(&self, other: &AlbumRef) -> bool {
        self.album == other.album
            && (self.artist == other.artist || self.artist.is_empty() || other.artist.is_empty())
            && (self.edition == other.edition || self.edition == Edition::Any || other.edition == Edition::Any)
    }

    pub fn year(&self) -> &str {
        self.date.get(..4).unwrap_or(&self.date)
    }

    /// `with_artist`: for a list of albums of many artists.
    pub fn entry(&self, with_artist: bool) -> Entry {
        let label = if with_artist && !self.artist.is_empty() {
            format!("{} – {}", self.artist, self.album)
        } else {
            self.album.clone()
        };
        Entry::Node { node: self.node(), label, note: self.year().to_owned(), badge: self.source }
    }
}

/// Parses the response of `list album group albumartist group date`
/// (with any of these groups, and with [`Caps::album_groups`]).
pub fn parse_albums(pairs: &Pairs) -> Vec<AlbumRef> {
    let mut out: Vec<AlbumRef> = Vec::new();
    let (mut artist, mut date, mut comment) = (String::new(), String::new(), String::new());
    // None: MPD does not say
    let mut id: Option<String> = None;
    let mut qobuz_id = String::new();

    for (key, value) in pairs {
        match key.as_str() {
            "AlbumArtist" => artist = value.clone(),
            "Date" => date = value.clone(),
            "Comment" => comment = value.clone(),
            ALBUM_ID => id = Some(value.clone()),
            QOBUZ_ALBUM_ID => qobuz_id = value.clone(),
            "Album" if !value.is_empty() => {
                let told = Source::of_comment(&comment);
                let (edition, source) = match &id {
                    _ if told.service() == Some(Service::Qobuz) => (Edition::Qobuz(qobuz_id.clone()), told),
                    _ if !qobuz_id.is_empty() => (Edition::Qobuz(qobuz_id.clone()), Source::Qobuz),
                    None => (Edition::Any, Source::Local),
                    Some(id) if id.is_empty() => (Edition::Local, Source::Local),
                    Some(id) => (Edition::Tidal(id.clone()), if told == Source::TidalHiRes { told } else { Source::Tidal }),
                };

                // the same album with two dates (of some of its songs) is one album
                match out.iter_mut().rev().take(400).find(|a| a.album == *value && a.artist == artist && a.edition == edition) {
                    Some(old) => {
                        if old.date.is_empty() || (!date.is_empty() && date < old.date) {
                            old.date = date.clone();
                        }
                        // Qobuz may have it in two qualities
                        if source.hires() {
                            old.source = source;
                        }
                    }
                    None => out.push(AlbumRef { artist: artist.clone(), album: value.clone(), date: date.clone(), edition, source }),
                }
            }
            _ => {}
        }
    }
    out
}

/// Parses the response of `list albumartist` (with `group
/// tidal_artistid`): names and what Tidal calls them, sorted.  An
/// artist who is both among the local music and in Tidal is one.
pub fn parse_artists(pairs: &Pairs) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut id = String::new();

    for (key, value) in pairs {
        match key.as_str() {
            ARTIST_ID => id = value.clone(),
            "AlbumArtist" if !value.is_empty() => out.push((value.clone(), id.clone())),
            _ => {}
        }
    }

    out.sort_by_cached_key(|(name, id)| (name.to_lowercase(), name.clone(), id.clone()));
    out.dedup();
    let known: Vec<bool> = out.iter().map(|(name, _)| out.iter().any(|(n, id)| n == name && !id.is_empty())).collect();
    let mut known = known.into_iter();
    out.retain(|(_, id)| !(known.next().unwrap_or(false) && id.is_empty()));
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayState {
    Play,
    Pause,
    Stop,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub state: PlayState,
    pub song_pos: Option<usize>,
    pub queue_len: usize,
    elapsed: f32,
    pub duration: f32,
    pub volume: Option<i32>,
    pub random: bool,
    pub repeat: bool,
    pub single: bool,
    pub consume: bool,
    pub audio: String,
    /// kbit/s right now.
    pub bitrate: u32,
    pub crossfade: u32,
    pub updating: bool,
    pub error: String,
    /// The outputs as they were with this status: what each device
    /// is getting, where MPD tells.
    pub outputs: Vec<Output>,
    fetched: Instant,
}

impl Status {
    pub fn parse(pairs: &Pairs) -> Status {
        let get = |key: &str| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let flag = |key: &str| get(key).is_some_and(|v| v != "0");

        Status {
            state: match get("state") {
                Some("play") => PlayState::Play,
                Some("pause") => PlayState::Pause,
                _ => PlayState::Stop,
            },
            song_pos: get("song").and_then(|v| v.parse().ok()),
            queue_len: get("playlistlength").and_then(|v| v.parse().ok()).unwrap_or(0),
            elapsed: get("elapsed").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            duration: get("duration").and_then(|v| v.parse().ok()).unwrap_or(0.0),
            volume: get("volume").and_then(|v| v.parse().ok()).filter(|v| *v >= 0),
            random: flag("random"),
            repeat: flag("repeat"),
            single: flag("single"),
            consume: flag("consume"),
            audio: get("audio").unwrap_or_default().to_owned(),
            bitrate: get("bitrate").and_then(|v| v.parse().ok()).unwrap_or(0),
            crossfade: get("xfade").and_then(|v| v.parse().ok()).unwrap_or(0),
            updating: get("updating_db").is_some(),
            error: get("error").unwrap_or_default().to_owned(),
            outputs: Vec::new(),
            fetched: Instant::now(),
        }
    }

    /// Does a device get the samples of the song as its decoder made
    /// them?  `None` where MPD does not tell, or no output is open.
    pub fn bit_perfect(&self) -> Option<bool> {
        if self.closed_output().is_some() {
            return None;
        }
        let told: Vec<bool> = self.outputs.iter().filter(|o| o.enabled).filter_map(|o| o.bit_perfect).collect();
        // a pipe for a meter next to the DAC is never bit-perfect,
        // and need not be
        (!told.is_empty()).then(|| told.contains(&true))
    }

    /// The format in which the device gets the audio: that of the
    /// one which gets it untouched, else of the first which is open
    /// and plays, else of the first which is open.  Empty where MPD
    /// does not tell.
    pub fn device_audio(&self) -> &str {
        let open = || self.outputs.iter().filter(|o| o.enabled && !o.audio.is_empty());
        open()
            .find(|o| o.bit_perfect == Some(true))
            .or_else(|| open().find(|o| o.plays()))
            .or_else(|| open().next())
            .map_or("", |o| o.audio.as_str())
    }

    /// The name of the output which should be playing, but which MPD
    /// could not open (e.g. the DAC is switched off): nothing is
    /// heard, though MPD plays on into a pipe for a meter.  Only
    /// where MPD tells which outputs are open.
    pub fn closed_output(&self) -> Option<&str> {
        if self.state != PlayState::Play {
            return None;
        }
        let on = || self.outputs.iter().filter(|o| o.enabled);
        let heard = on().any(|o| o.plays() && !o.audio.is_empty());
        // while none is open, MPD may just not tell
        let told = on().any(|o| !o.audio.is_empty());
        if heard || !told {
            return None;
        }
        on().find(|o| o.plays()).map(|o| o.name.as_str())
    }

    /// The position in the song right now.
    pub fn elapsed(&self) -> f32 {
        let mut t = self.elapsed;
        if self.state == PlayState::Play {
            t += self.fetched.elapsed().as_secs_f32();
        }
        if self.duration > 0.0 { t.min(self.duration) } else { t }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub id: u32,
    pub name: String,
    pub plugin: String,
    pub enabled: bool,
    /// The format in which the device gets the audio; empty if the
    /// output is not open or MPD does not tell.
    pub audio: String,
    /// What MPD says about the way to the device, if it says.
    pub bit_perfect: Option<bool>,
}

/// The outputs which copy the audio somewhere instead of playing it.
const TAPS: [&str; 4] = ["fifo", "pipe", "null", "recorder"];

impl Output {
    /// Is this where the music is heard, as opposed to a pipe for a
    /// meter or a file?
    pub fn plays(&self) -> bool {
        !TAPS.contains(&self.plugin.as_str())
    }
}

/// What the server is and can do.
#[derive(Clone, Debug, Default)]
pub struct Server {
    pub outputs: Vec<Output>,
    pub stats: Pairs,
    pub replay_gain: String,
}

pub fn parse_outputs(pairs: &Pairs) -> Vec<Output> {
    let mut out: Vec<Output> = Vec::new();
    for (key, value) in pairs {
        match (key.as_str(), out.last_mut()) {
            ("outputid", _) => out.push(Output { id: value.parse().unwrap_or(0), ..Output::default() }),
            ("outputname", Some(o)) => o.name = value.clone(),
            ("plugin", Some(o)) => o.plugin = value.clone(),
            ("outputenabled", Some(o)) => o.enabled = value == "1",
            ("audio", Some(o)) => o.audio = value.clone(),
            ("bitperfect", Some(o)) => o.bit_perfect = Some(value == "1"),
            _ => {}
        }
    }
    out
}

pub fn fmt_time(seconds: f32) -> String {
    let s = seconds.max(0.0).round() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// `3 d 4 h`, `4 h 12 min`, `12 min`.
pub fn fmt_long(seconds: u64) -> String {
    let (d, h, m) = (seconds / 86400, seconds / 3600 % 24, seconds / 60 % 60);
    if d > 0 {
        format!("{d} d {h} h")
    } else if h > 0 {
        format!("{h} h {m} min")
    } else {
        format!("{m} min")
    }
}

/// `192000:24:2` becomes `192 kHz · 24 bit`.
pub fn fmt_audio(audio: &str) -> String {
    let mut parts = audio.split(':');
    let Some(rate) = parts.next().filter(|r| !r.is_empty()) else {
        return String::new();
    };

    let Ok(hz) = rate.parse::<u32>() else {
        // e.g. "dsd64"
        return rate.to_uppercase();
    };

    let khz = hz as f32 / 1000.0;
    let rate = if hz % 1000 == 0 { format!("{} kHz", hz / 1000) } else { format!("{khz:.1} kHz") };

    match parts.next() {
        Some("dsd") => "DSD".to_owned(),
        Some("f") => format!("{rate} · float"),
        Some(bits) if bits.parse::<u32>().is_ok() => format!("{rate} · {bits} bit"),
        _ => rate,
    }
}

/// The name of the directory which the Tidal plugin gives to something
/// with this name.
pub fn tidal_segment(name: &str) -> String {
    let s: String = name.chars().map(|c| if c == '/' { '\u{2215}' } else if c.is_control() || c.is_whitespace() { ' ' } else { c }).collect();
    let s = s.trim_matches(' ');
    if s.is_empty() || s == "." || s == ".." { format!("_{s}") } else { s.to_owned() }
}

/// `lsinfo "a b"`.
pub fn lsinfo(path: &str) -> String {
    if path.is_empty() { "lsinfo".to_owned() } else { format!("lsinfo {}", quote(path)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_device_gets() {
        // an MPD which tells: the DAC untouched, and a pipe for a meter
        let mut status = Status::parse(&pairs("state: play\naudio: 96000:24:2"));
        status.outputs = parse_outputs(&pairs(
            "outputid: 0\noutputname: DAC\nplugin: alsa\noutputenabled: 1\nattribute: dop=0\naudio: 96000:32:2\nbitperfect: 1\n\
             outputid: 1\noutputname: VU meter\nplugin: fifo\noutputenabled: 1\naudio: 44100:16:2\nbitperfect: 0",
        ));
        assert_eq!(status.outputs.len(), 2);
        assert_eq!((status.outputs[0].name.as_str(), status.outputs[0].audio.as_str(), status.outputs[0].bit_perfect), ("DAC", "96000:32:2", Some(true)));
        assert_eq!(status.bit_perfect(), Some(true));
        assert_eq!(status.device_audio(), "96000:32:2");

        // the DAC resamples: the first open output is what is shown
        status.outputs[0].bit_perfect = Some(false);
        status.outputs[0].audio = "48000:16:2".to_owned();
        assert_eq!(status.bit_perfect(), Some(false));
        assert_eq!(status.device_audio(), "48000:16:2");

        // an output which is switched off does not count
        status.outputs[0].bit_perfect = Some(true);
        status.outputs[0].enabled = false;
        assert_eq!(status.bit_perfect(), Some(false));
        assert_eq!(status.device_audio(), "44100:16:2");

        // an MPD which does not tell, or an output which is not open
        status.outputs = parse_outputs(&pairs("outputid: 0\noutputname: DAC\nplugin: alsa\noutputenabled: 1\nattribute: dop=0"));
        assert_eq!(status.outputs[0].bit_perfect, None);
        assert_eq!(status.bit_perfect(), None);
        assert_eq!(status.device_audio(), "");
        status.outputs.clear();
        assert_eq!(status.bit_perfect(), None);
    }

    #[test]
    fn a_dac_which_is_not_there() {
        // MPD plays on into the pipe of the meter, and nothing is heard
        let mut status = Status::parse(&pairs("state: play\naudio: 176400:32:2"));
        status.outputs = parse_outputs(&pairs(
            "outputid: 0\noutputname: DAC\nplugin: alsa\noutputenabled: 1\nattribute: dop=0\n\
             outputid: 1\noutputname: VU meter\nplugin: fifo\noutputenabled: 1\naudio: 44100:16:2\nbitperfect: 0",
        ));
        assert_eq!(status.closed_output(), Some("DAC"));
        assert_eq!(status.bit_perfect(), None);

        // it is back
        status.outputs[0].audio = "176400:32:2".to_owned();
        status.outputs[0].bit_perfect = Some(true);
        assert_eq!(status.closed_output(), None);
        assert_eq!(status.bit_perfect(), Some(true));

        // a DAC which resamples is shown, not the pipe before it
        status.outputs.swap(0, 1);
        status.outputs[1].bit_perfect = Some(false);
        status.outputs[1].audio = "48000:16:2".to_owned();
        assert_eq!(status.device_audio(), "48000:16:2");

        // switched off on purpose, or only a pipe: nothing is missing
        status.outputs[1].audio.clear();
        status.outputs[1].enabled = false;
        assert_eq!(status.closed_output(), None);
        assert_eq!(status.device_audio(), "44100:16:2");
        status.outputs.truncate(1);
        assert_eq!(status.closed_output(), None);

        // an MPD which does not tell what is open, and one which is paused
        status.outputs = parse_outputs(&pairs("outputid: 0\noutputname: DAC\nplugin: alsa\noutputenabled: 1"));
        assert_eq!(status.closed_output(), None);
        status.outputs = parse_outputs(&pairs(
            "outputid: 0\noutputname: DAC\nplugin: alsa\noutputenabled: 1\n\
             outputid: 1\noutputname: VU meter\nplugin: fifo\noutputenabled: 1\naudio: 44100:16:2\nbitperfect: 0",
        ));
        status.state = PlayState::Pause;
        assert_eq!(status.closed_output(), None);
    }

    fn pairs(text: &str) -> Pairs {
        text.lines()
            .map(|l| l.split_once(": ").unwrap())
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect()
    }

    #[test]
    fn listing() {
        let p = pairs(
            "directory: Tidal/Albums/A - B (1955)\n\
             Last-Modified: 2020\n\
             playlist: x.m3u\n\
             Last-Modified: 2020\n\
             file: tidal://track/12\n\
             Title: One\n\
             Artist: X\n\
             Artist: Y\n\
             Track: 3/12\n\
             duration: 61.5\n\
             Genre: Jazz\n\
             Comment: TIDAL HI-RES\n\
             file: rips/a/b.flac\n\
             Time: 10",
        );
        let e = parse_entries(&p, "Tidal/Albums");
        assert_eq!(e.len(), 3);
        assert!(matches!(&e[0], Entry::Node { node: Node::Dir(d), label, .. } if d == "Tidal/Albums/A - B (1955)" && label == "A - B (1955)"));

        let s = e[1].song().unwrap();
        assert_eq!((s.title(), s.artist.as_str(), s.track), ("One", "X, Y", Some(3)));
        assert_eq!(s.source(), Source::TidalHiRes);
        assert_eq!(s.tidal_id(), Some("12"));
        assert_eq!(s.tag("Genre"), Some("Jazz"));
        assert_eq!(s.main_artist(), "X");

        let s = e[2].song().unwrap();
        assert_eq!((s.title(), s.duration, s.source()), ("b.flac", Some(10.0), Source::Local));
        assert_eq!(s.tidal_id(), None);
    }

    #[test]
    fn slash_in_name() {
        let p = pairs("directory: Tidal/Albums/AC/DC - Back");
        let e = parse_entries(&p, "Tidal/Albums");
        assert!(matches!(&e[0], Entry::Node { label, .. } if label == "AC/DC - Back"));
        assert_eq!(tidal_segment(" AC/DC "), "AC\u{2215}DC");
    }

    #[test]
    fn albums() {
        let p = pairs(
            "Date: 1973-05-25\n\
             AlbumArtist: Mike Oldfield\n\
             Album: Tubular Bells\n\
             Album: Tubular Bells (50th)\n\
             Date: 1992\n\
             AlbumArtist: Mike Oldfield\n\
             Album: Tubular Bells II\n\
             Album: Tubular Bells\n\
             AlbumArtist: Duo Sonare\n\
             Album: Tubular Bells",
        );
        let a = parse_albums(&p);
        assert_eq!(a.len(), 4);
        assert_eq!((a[0].album.as_str(), a[0].year()), ("Tubular Bells", "1973"));
        assert_eq!(a[3].artist, "Duo Sonare");
    }

    #[test]
    fn queries() {
        // an MPD with the ids of Tidal, one without, and ones which
        // have the libraries of the services in these directories
        let ids = Caps { ids: true, ..Caps::default() };
        let plain = Caps::default();
        let tidal_there = Caps { tidal: Some("Tidal/".into()), ..ids.clone() };
        let qobuz_there = Caps { qobuz: Some("Qobuz/".into()), ..ids.clone() };

        let q = Query::words(" tubular ");
        assert_eq!(q.songs_command(9, &ids), r#"search "(any contains \"tubular\")" window 0:9"#);
        assert_eq!(q.albums_command(&ids).unwrap(), r#"list album "(album contains_ci \"tubular\")" group albumartist group date"#);
        assert_eq!(q.artists_command(&ids).unwrap(), r#"list albumartist "(albumartist contains_ci \"tubular\")""#);

        let local = Query { scope: Scope::Local, ..q.clone() };
        assert_eq!(local.songs_command(9, &ids), r#"search "((any contains \"tubular\") AND (TIDAL_ALBUMID == \"\"))" window 0:9"#);
        // an MPD which does not know the ids
        assert_eq!(local.songs_command(9, &plain), q.songs_command(9, &plain));
        assert_eq!(local.label(), "tubular · in local music");
        // what is from Qobuz has no id, but a comment
        assert_eq!(
            local.songs_command(9, &qobuz_there),
            r#"search "((any contains \"tubular\") AND (TIDAL_ALBUMID == \"\") AND (comment != \"QOBUZ\") AND (comment != \"QOBUZ HI-RES\"))" window 0:9"#
        );

        let tidal = Query { scope: Scope::Tidal, ..q.clone() };
        assert_eq!(
            tidal.artists_command(&ids).unwrap(),
            r#"list albumartist "((albumartist contains_ci \"tubular\") AND (TIDAL_ALBUMID != \"\"))""#
        );
        // only Tidal is asked once it is known where it is
        assert_eq!(
            tidal.artists_command(&tidal_there).unwrap(),
            r#"list albumartist "((albumartist contains_ci \"tubular\") AND (base \"Tidal\") AND (TIDAL_ALBUMID != \"\"))""#
        );

        let qobuz = Query { scope: Scope::Qobuz, ..q.clone() };
        assert_eq!(qobuz.songs_command(9, &qobuz_there), r#"search "((any contains \"tubular\") AND (base \"Qobuz\"))" window 0:9"#);
        assert_eq!(qobuz.label(), "tubular · in Qobuz");
        // not found (yet): everything is searched, and sorted out here
        assert_eq!(qobuz.songs_command(9, &ids), q.songs_command(9, &ids));
        assert!(ids.scope(Scope::Qobuz).is_none() && qobuz_there.scope(Scope::Qobuz).is_some() && plain.scope(Scope::Local).is_none());
        // an MPD whose whole database is Qobuz
        let only = Caps { qobuz: Some(String::new()), ..Caps::default() };
        assert_eq!(qobuz.songs_command(9, &only), q.songs_command(9, &only));
        assert!(only.scope(Scope::Qobuz).is_some());

        assert!(Scope::Tidal.allows(Source::TidalHiRes) && !Scope::Tidal.allows(Source::Local) && Scope::Local.allows(Source::Local));
        assert!(Scope::Qobuz.allows(Source::QobuzHiRes) && !Scope::Qobuz.allows(Source::Tidal) && !Scope::Tidal.allows(Source::Qobuz));
        assert!(!Scope::Local.allows(Source::Qobuz));
        assert_eq!(Scope::choices(&[]), [Scope::All, Scope::Local]);
        assert_eq!(Scope::choices(&[Service::Qobuz]), [Scope::All, Scope::Local, Scope::Qobuz]);
        assert_eq!(Scope::choices(&Service::ALL), [Scope::All, Scope::Local, Scope::Tidal, Scope::Qobuz]);

        let q = Query { artist: "oldfield".into(), title: "shadow".into(), ..Query::default() };
        assert!(q.advanced() && q.albums_command(&ids).is_none() && q.artists_command(&ids).is_none());
        assert_eq!(q.songs_command(9, &ids), r#"search "((artist contains \"oldfield\") AND (title contains \"shadow\"))" window 0:9"#);
        assert_eq!(q.label(), "artist: oldfield · title: shadow");

        assert_eq!(
            Node::album_command("findadd", "Mike Oldfield", "Crises", &Edition::Any, &ids),
            r#"findadd "((album == \"Crises\") AND (albumartist == \"Mike Oldfield\"))""#
        );
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Local, &ids),
            r#"find "((album == \"Crises\") AND (albumartist == \"Mike Oldfield\") AND (TIDAL_ALBUMID == \"\"))""#
        );
        assert_eq!(Node::album_command("find", "", "Crises", &Edition::Any, &ids), r#"find "(album == \"Crises\")""#);
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Tidal("77".into()), &ids),
            r#"find "(TIDAL_ALBUMID == \"77\")""#
        );
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Tidal("77".into()), &tidal_there),
            r#"find "((TIDAL_ALBUMID == \"77\") AND (base \"Tidal\"))""#
        );
        // an MPD without the ids can not tell the editions apart
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Local, &plain),
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Any, &plain)
        );
        // Qobuz: by title and artist, in its directory
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Qobuz(String::new()), &qobuz_there),
            r#"find "((album == \"Crises\") AND (albumartist == \"Mike Oldfield\") AND (base \"Qobuz\"))""#
        );
        // an id which this MPD does not understand is of no use
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Qobuz("ab12".into()), &qobuz_there),
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Qobuz(String::new()), &qobuz_there)
        );

        // an MPD which knows the ids of Qobuz: the id says it all,
        // and the local music is found without asking Qobuz
        let qobuz_ids = Caps { qobuz_ids: true, ..qobuz_there.clone() };
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Qobuz("ab12".into()), &qobuz_ids),
            r#"find "((QOBUZ_ALBUMID == \"ab12\") AND (base \"Qobuz\"))""#
        );
        assert_eq!(
            Node::album_command("find", "", "Crises", &Edition::Local, &qobuz_ids),
            r#"find "((album == \"Crises\") AND (TIDAL_ALBUMID == \"\") AND (QOBUZ_ALBUMID == \"\"))""#
        );
        assert_eq!(
            local.songs_command(9, &qobuz_ids),
            r#"search "((any contains \"tubular\") AND (TIDAL_ALBUMID == \"\") AND (QOBUZ_ALBUMID == \"\"))" window 0:9"#
        );
        assert_eq!(
            qobuz.songs_command(9, &qobuz_ids),
            r#"search "((any contains \"tubular\") AND (base \"Qobuz\") AND (QOBUZ_ALBUMID != \"\"))" window 0:9"#
        );
        assert_eq!(qobuz_ids.album_groups(), " group tidal_albumid group qobuz_albumid group comment");
        assert_eq!(ids.album_groups(), " group tidal_albumid group comment");
        assert_eq!((plain.album_groups().as_str(), plain.artist_groups()), ("", ""));
        assert_eq!(
            Node::album_command("find", "Mike Oldfield", "Crises", &Edition::Local, &qobuz_there),
            r#"find "((album == \"Crises\") AND (albumartist == \"Mike Oldfield\") AND (TIDAL_ALBUMID == \"\") AND (comment != \"QOBUZ\") AND (comment != \"QOBUZ HI-RES\"))""#
        );
    }

    #[test]
    fn qobuz() {
        // a song as the Qobuz plugin gives it, and one which was only queued
        let song = parse_entries(&pairs("file: qobuz://track/49627892\nTitle: Starless\nAlbum: Red\nAlbumArtist: King Crimson\nComment: QOBUZ HI-RES"), "");
        let song = song[0].song().unwrap();
        assert_eq!((song.source(), song.edition(true), song.tidal_id()), (Source::QobuzHiRes, Edition::Qobuz(String::new()), None));
        // with the ids of an MPD which tells them
        let song = parse_entries(
            &pairs("file: qobuz://track/49627892\nAlbum: Red\nAlbumArtist: King Crimson\nComment: QOBUZ\nQOBUZ_ALBUMID: ab12\nQOBUZ_ARTISTID: 77"),
            "",
        );
        let song = song[0].song().unwrap();
        assert_eq!((song.edition(true), song.qobuz_artist_id.as_str()), (Edition::Qobuz("ab12".into()), "77"));
        assert_eq!(song.cover_key(), "qobuz\u{1f}ab12");
        assert!(song.album_id.is_empty() && song.main_artist_id().is_empty());
        let bare = Song { uri: "qobuz://track/1".into(), ..Song::default() };
        assert_eq!((bare.source(), bare.source().name(), bare.source().hires()), (Source::Qobuz, "Qobuz", false));
        assert_eq!(Song { uri: "tidal://track/1".into(), ..Song::default() }.source(), Source::Tidal);
        assert_eq!(Song { uri: "a/b.flac".into(), comment: "nice".into(), ..Song::default() }.source(), Source::Local);

        // albums: the comment tells those of Qobuz, which have no id;
        // the same album in two qualities is one, in the better one
        let albums = parse_albums(&pairs(
            "Comment: \nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\n\
             Comment: QOBUZ\nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\nAlbum: USA\n\
             Comment: QOBUZ HI-RES\nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\n\
             Comment: TIDAL\nTIDAL_ALBUMID: 5\nDate: 1974\nAlbum: Red",
        ));
        let told: Vec<(&str, &Edition, Source)> = albums.iter().map(|a| (a.album.as_str(), &a.edition, a.source)).collect();
        assert_eq!(
            told,
            [
                ("Red", &Edition::Local, Source::Local),
                ("Red", &Edition::Qobuz(String::new()), Source::QobuzHiRes),
                ("USA", &Edition::Qobuz(String::new()), Source::Qobuz),
                ("Red", &Edition::Tidal("5".into()), Source::Tidal),
            ]
        );

        // with ids, each edition in Qobuz is an album of its own
        let albums = parse_albums(&pairs(
            "Comment: \nQOBUZ_ALBUMID: \nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\n\
             Comment: QOBUZ\nQOBUZ_ALBUMID: a1\nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\n\
             Comment: QOBUZ HI-RES\nQOBUZ_ALBUMID: b2\nTIDAL_ALBUMID: \nDate: 1974\nAlbum: Red\n\
             Comment: TIDAL\nQOBUZ_ALBUMID: \nTIDAL_ALBUMID: 5\nDate: 1974\nAlbum: Red",
        ));
        let told: Vec<(&Edition, Source)> = albums.iter().map(|a| (&a.edition, a.source)).collect();
        assert_eq!(
            told,
            [
                (&Edition::Local, Source::Local),
                (&Edition::Qobuz("a1".into()), Source::Qobuz),
                (&Edition::Qobuz("b2".into()), Source::QobuzHiRes),
                (&Edition::Tidal("5".into()), Source::Tidal),
            ]
        );
    }

    #[test]
    fn editions() {
        // the last group comes first
        let p = pairs(
            "Comment: \n\
             TIDAL_ALBUMID: \n\
             Date: 1977\n\
             AlbumArtist: David Bowie\n\
             Album: Low\n\
             Date: 1977-10-14\n\
             AlbumArtist: David Bowie\n\
             Album: Low\n\
             Comment: TIDAL\n\
             TIDAL_ALBUMID: 84556458\n\
             Date: 1977-01-14\n\
             AlbumArtist: David Bowie\n\
             Album: Low\n\
             Comment: TIDAL HI-RES\n\
             TIDAL_ALBUMID: 80419795\n\
             Date: 1977-01-14\n\
             AlbumArtist: David Bowie\n\
             Album: Low",
        );
        let a = parse_albums(&p);
        assert_eq!(a.len(), 3);
        assert_eq!((&a[0].edition, a[0].source, a[0].year()), (&Edition::Local, Source::Local, "1977"));
        assert_eq!((&a[1].edition, a[1].source), (&Edition::Tidal("84556458".into()), Source::Tidal));
        assert_eq!((&a[2].edition, a[2].source), (&Edition::Tidal("80419795".into()), Source::TidalHiRes));
        assert!(!a[1].is(&a[2]) && !a[0].is(&a[1]));

        // an MPD which does not know the ids
        let a = parse_albums(&pairs("AlbumArtist: David Bowie\nAlbum: Low"));
        assert_eq!(a[0].edition, Edition::Any);
        assert!(matches!(a[0].entry(false), Entry::Node { badge: Source::Local, .. }));

        let s = parse_entries(
            &pairs(
                "file: tidal://track/80654035\n\
                 Artist: David Bowie\n\
                 Artist: Brian Eno\n\
                 Album: Low\n\
                 Comment: TIDAL\n\
                 TIDAL_ALBUMID: 80654032\n\
                 TIDAL_ARTISTID: 4768\n\
                 TIDAL_ARTISTID: 9\n\
                 file: a/b.flac\n\
                 Artist: David Bowie\n\
                 AlbumArtist: Brian Eno\n\
                 Album: Low",
            ),
            "",
        );
        let (tidal, local) = (s[0].song().unwrap(), s[1].song().unwrap());
        assert_eq!((tidal.main_artist(), tidal.main_artist_id()), ("David Bowie", "4768"));
        assert_eq!(tidal.edition(true), Edition::Tidal("80654032".into()));
        assert_eq!(tidal.cover_key(), "tidal\u{1f}80654032");
        assert!(tidal.tags.is_empty());
        assert_eq!((local.main_artist(), local.main_artist_id()), ("Brian Eno", ""));
        assert_eq!((local.edition(true), local.edition(false)), (Edition::Local, Edition::Any));
        assert!(AlbumRef::of(tidal, true).is(&a[0]) && !AlbumRef::of(tidal, true).is(&AlbumRef::of(local, true)));
    }

    #[test]
    fn artists() {
        let p = pairs(
            "TIDAL_ARTISTID: \n\
             AlbumArtist: Yes\n\
             AlbumArtist: \n\
             AlbumArtist: David Bowie\n\
             TIDAL_ARTISTID: 4768\n\
             AlbumArtist: David Bowie\n\
             TIDAL_ARTISTID: 5\n\
             AlbumArtist: air\n\
             TIDAL_ARTISTID: 6\n\
             AlbumArtist: Air",
        );
        let a: Vec<(&str, &str)> = [("Air", "6"), ("air", "5"), ("David Bowie", "4768"), ("Yes", "")].into();
        assert_eq!(parse_artists(&p).iter().map(|(n, i)| (n.as_str(), i.as_str())).collect::<Vec<_>>(), a);

        // an MPD which does not know the ids
        assert_eq!(parse_artists(&pairs("AlbumArtist: b\nAlbumArtist: A\nAlbumArtist: b")).len(), 2);
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_time(59.6), "1:00");
        assert_eq!(fmt_time(3725.0), "1:02:05");
        assert_eq!(fmt_long(90000), "1 d 1 h");
        assert_eq!(fmt_audio("192000:24:2"), "192 kHz · 24 bit");
        assert_eq!(fmt_audio("44100:16:2"), "44.1 kHz · 16 bit");
        assert_eq!(fmt_audio("dsd64:2"), "DSD64");
        assert_eq!(fmt_audio(""), "");
    }
}
