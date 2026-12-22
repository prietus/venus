//! Background tasks which talk to MPD, so the screen never waits.

use std::sync::Arc;
use std::time::Duration;

use image::DynamicImage;
use ratatui_image::protocol::Protocol;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::lyrics::Lyrics;
use crate::meta::{AlbumInfo, ArtistInfo};
use crate::stats::{Library, Play, parse_history};
use crate::streaming::{Kind, verb};
use crate::model::{
    ALBUM_ID, ARTIST_ID, AlbumRef, Caps, Edition, Entry, Node, PlayState, Query, Server, Service, Song, Source, Status, lsinfo,
    QOBUZ_ALBUM_ID, QOBUZ_ARTIST_ID, parse_albums, parse_artists, parse_entries, parse_outputs, tidal_segment,
};
use crate::mpd::{Conn, Error, Response, Target, all_of, filter, quote, term};

/// The directories which the Tidal plugin adds to each artist.
pub const ARTIST_EXTRAS: [&str; 4] = ["Top Tracks", "Radio", "Similar Artists", "Singles & EPs"];

/// The ones of the Qobuz plugin: more kinds of releases.
const QOBUZ_ARTIST_EXTRAS: [&str; 3] = ["Compilations", "Live", "Singles & EPs"];

const SEARCH_SONGS: usize = 300;
const SEARCH_ALBUMS: usize = 40;
const SEARCH_ARTISTS: usize = 24;

/// The cover with this name, scaled to this number of cells.
pub type ProtoKey = (String, u16, u16);

/// What MPD says about itself when it is reached.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Linked {
    /// Does it know the ids of Tidal's albums and artists
    /// ([`Caps::ids`])?
    pub ids: bool,
    /// And those of Qobuz ([`Caps::qobuz_ids`])?
    pub qobuz_ids: bool,
    /// Does it have the commands `tidalinfo` and `qobuzinfo`?
    pub tidal_info: bool,
    pub qobuz_info: bool,
    /// Does it write down what it plays (the command `history`)?
    pub history: bool,
    /// The streaming services it is configured to play.
    pub services: Vec<Service>,
}

/// The key of the id of a mix in the responses of MPD.
const MIX_ID: &str = "TIDAL_MIXID";

/// The ids of the favorite albums, artists or mixes in a service.
pub enum Ids {
    Known(Vec<String>),
    /// This MPD does not have the command which tells them.
    Unsupported,
    /// E.g. the service can not be reached now.
    Failed,
}

/// The favorites in one service, as MPD tells them.
pub struct Favorites {
    /// The favorite tracks; `None`: this MPD has none.
    pub uris: Option<Vec<String>>,
    pub albums: Ids,
    pub artists: Ids,
    /// Only Tidal has these.
    pub mixes: Ids,
}

/// Something to load.  A worker does one of these at a time.
pub enum Job {
    List { node: Node, caps: Caps },
    Cover { key: String, uri: String },
    /// The cover of this song as MPD has it, written into a file
    /// with this name for a viewer.
    Picture { uri: String, name: String },
    Favorites,
    /// What is this directory in Tidal?  `page`: it is the list on
    /// the screen, not a row of it.
    Resolve { service: Service, uri: String, label: String, page: bool },
    /// What does Tidal or Qobuz know about this?  `id`: see
    /// [`Kind::command`]; `key` and `song` come back with the answer.
    Info { service: Service, kind: Kind, id: String, key: String, song: Box<Song> },
    Server,
    /// The songs which were played, from this place in the history
    /// on, at most [`HISTORY_PAGE`] of them.
    History { from: usize },
    /// What is in the library, for the Stats tab.
    Library,
}

/// MPD closes a connection which is sent more than fits into its
/// buffer (8 MiB unless configured), so the history is read in pieces.
pub const HISTORY_PAGE: usize = 2000;

/// Something to do; these are executed in order.
pub enum Ctl {
    Run { commands: Vec<String>, done: Option<String> },
    PlayNow(String),
    Status,
    Queue,
}

pub enum Event {
    Listing { worker: Option<usize>, node: Node, result: Result<Vec<Entry>, String> },
    Cover { worker: usize, key: String, image: Option<Arc<DynamicImage>> },
    /// The answer to [`Job::Picture`]: the path of the file.
    Picture { worker: usize, result: Result<String, String> },
    /// The favorites in each service.
    Favorites { worker: usize, lists: Vec<(Service, Favorites)> },
    /// The answer to [`Job::Resolve`]: the kind (`album`, `artist`,
    /// `mix`, `playlist`) and the id.
    Resolved { worker: usize, service: Service, uri: String, label: String, page: bool, result: Result<(String, String), String> },
    /// The answer to [`Job::Info`], as MPD sends it.
    ServiceInfo { worker: usize, service: Service, kind: Kind, key: String, song: Box<Song>, result: Result<Vec<(String, String)>, String> },
    Server { worker: usize, server: Option<Server> },
    /// The answer to [`Job::History`].
    History { worker: usize, from: usize, result: Result<Vec<Play>, String> },
    Library { worker: usize, result: Result<Library, String> },
    Status(Status, Option<Song>),
    /// The desktop asks for this, see [`crate::mpris`].
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    Desktop(crate::mpris::Command),
    Done(String),
    Failed(String),
    Changed(Vec<String>),
    /// Is MPD there, and what does it have?
    Link(Result<Linked, String>),
    Proto(ProtoKey, Option<Protocol>),
    /// The lyrics of the song with this URI.
    Lyrics(String, Result<Option<Lyrics>, String>),
    AlbumInfo(String, Result<Option<AlbumInfo>, String>),
    ArtistInfo(String, Result<Option<ArtistInfo>, String>),
}

/// A connection which is opened when needed.  MPD closes connections
/// which are not used for a while, therefore a command which fails on
/// an old connection is repeated on a new one.
struct Link {
    target: Target,
    conn: Option<Conn>,
}

/// Runs an expression with the connection `$c`; see [`Link`].
macro_rules! with {
    ($link:expr, |$c:ident| $body:expr) => {{
        loop {
            let reused = $link.conn.is_some();
            if !reused {
                match Conn::connect(&$link.target).await {
                    Ok(conn) => $link.conn = Some(conn),
                    Err(e) => break Err(e),
                }
            }

            let $c = $link.conn.as_mut().unwrap();
            let result = $body;
            if let Err(e) = &result {
                if e.is_fatal() {
                    $link.conn = None;
                    if reused && !matches!(e, Error::Timeout) {
                        continue;
                    }
                }
            }
            break result;
        }
    }};
}

/// A command which MPD refuses is no reason to give up the rest.
fn soft(result: Result<Response, Error>) -> Result<Option<Response>, Error> {
    match result {
        Ok(response) => Ok(Some(response)),
        Err(Error::Ack { .. }) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Those which are (or begin with) what was asked for come first.
fn rank(name: &str, wanted: &str) -> u8 {
    let name = name.to_lowercase();
    if wanted.is_empty() {
        2
    } else if name == wanted {
        0
    } else if name.starts_with(wanted) {
        1
    } else {
        2
    }
}

/// A `list album` command whose response tells Tidal's albums apart,
/// if this MPD can do that.
fn albums_command(command: &str, caps: &Caps) -> String {
    format!("{command}{}", caps.album_groups())
}

/// The same for `list albumartist`.
fn artists_command(command: &str, caps: &Caps) -> String {
    format!("{command}{}", caps.artist_groups())
}

async fn search(conn: &mut Conn, query: &Query, caps: &Caps) -> Result<Vec<Entry>, Error> {
    let songs = parse_entries(&conn.run(&query.songs_command(SEARCH_SONGS, caps)).await?.pairs, "");
    // an MPD which can not search in one place only searches everywhere
    let songs: Vec<&Song> = songs.iter().filter_map(|e| e.song()).filter(|s| query.scope.allows(s.source())).collect();
    let listed = caps.scope(query.scope).is_some();

    // albums: those with this title, then those of the songs
    let mut albums: Vec<AlbumRef> = Vec::new();
    if let Some(command) = query.albums_command(caps).filter(|_| listed) {
        if let Some(r) = soft(conn.run(&albums_command(&command, caps)).await)? {
            albums = parse_albums(&r.pairs);
            albums.retain(|a| query.scope.allows(a.source));
            let wanted = if query.album.trim().is_empty() { query.any.trim() } else { query.album.trim() }.to_lowercase();
            albums.sort_by_cached_key(|a| (rank(&a.album, &wanted), a.artist.to_lowercase(), a.date.clone()));
            albums.truncate(SEARCH_ALBUMS);
        }
    }
    let direct = albums.len();
    for song in &songs {
        if albums.len() >= direct + 16 {
            break;
        }
        let album = AlbumRef::of(song, caps.ids);
        if !album.album.is_empty() && !albums.iter().any(|a| a.is(&album)) {
            albums.push(album);
        }
    }

    // artists: those with this name, then those of the songs
    let mut artists: Vec<(String, String)> = Vec::new();
    if let Some(command) = query.artists_command(caps).filter(|_| listed) {
        if let Some(r) = soft(conn.run(&artists_command(&command, caps)).await)? {
            artists = parse_artists(&r.pairs);
            let wanted = if query.artist.trim().is_empty() { query.any.trim() } else { query.artist.trim() }.to_lowercase();
            artists.sort_by_cached_key(|(name, _)| (rank(name, &wanted), name.to_lowercase()));
            artists.truncate(SEARCH_ARTISTS);
        }
    }
    let direct = artists.len();
    for song in &songs {
        if artists.len() >= direct + 8 {
            break;
        }
        let (name, id) = (song.main_artist(), song.main_artist_id());
        match artists.iter_mut().find(|(n, i)| n.eq_ignore_ascii_case(name) && (i == id || i.is_empty() || id.is_empty())) {
            // now it is known which one this is
            Some((_, old)) if old.is_empty() => *old = id.to_owned(),
            Some(_) => {}
            None if name.is_empty() => {}
            None => artists.push((name.to_owned(), id.to_owned())),
        }
    }

    let mut entries = Vec::new();
    if !albums.is_empty() {
        entries.push(Entry::Header(format!("Albums · {}", albums.len())));
        entries.extend(albums.iter().map(|a| a.entry(true)));
    }
    if !artists.is_empty() {
        entries.push(Entry::Header(format!("Artists · {}", artists.len())));
        entries.extend(artists.into_iter().map(|(name, id)| Entry::node(Node::Artist { name: name.clone(), id }, name)));
    }
    if !songs.is_empty() {
        let more = if songs.len() >= SEARCH_SONGS { "+" } else { "" };
        entries.push(Entry::Header(format!("Songs · {}{more}", songs.len())));
        entries.extend(songs.into_iter().cloned().map(Entry::Song));
    }
    Ok(entries)
}

async fn artist(conn: &mut Conn, name: &str, id: &str, caps: &Caps) -> Result<Vec<Entry>, Error> {
    let mut id = id.to_owned();
    let mut albums;
    let groups = caps.album_groups();
    // the ids of Qobuz's artists come with the albums, where MPD knows them
    let qobuz_group = if caps.qobuz_ids { " group qobuz_artistid" } else { "" };
    let named;

    if caps.ids && !id.is_empty() {
        // exactly this artist in Tidal, and what else has this name:
        // the local music, and Qobuz
        let command = format!("list album {} group date{groups}", filter(&[(ARTIST_ID, "==", &id)]));
        albums = parse_albums(&conn.run(&command).await?.pairs);

        let other = all_of(&[term("albumartist", "==", name), term(ALBUM_ID, "==", "")]);
        let command = format!("list album {other} group date{groups}{qobuz_group}");
        named = conn.run(&command).await?.pairs;
        albums.extend(parse_albums(&named));
    } else {
        let command = format!("list album {} group date{groups}{}{qobuz_group}", filter(&[("albumartist", "==", name)]), caps.artist_groups());
        named = conn.run(&command).await?.pairs;
        // this is how Tidal calls the artist with this name
        id = named.iter().find(|(k, v)| k == ARTIST_ID && !v.is_empty()).map(|(_, v)| v.clone()).unwrap_or_default();
        albums = parse_albums(&named);
    }

    // and this is how Qobuz does: the artist of most of these albums
    let mut qobuz_ids: Vec<&str> = named.iter().filter(|(k, v)| k == QOBUZ_ARTIST_ID && !v.is_empty()).map(|(_, v)| v.as_str()).collect();
    qobuz_ids.sort_unstable();
    let qobuz_id = qobuz_ids.chunk_by(|a, b| a == b).max_by_key(|same| same.len()).map(|same| same[0].to_owned());

    for album in &mut albums {
        album.artist = name.to_owned();
    }
    albums.sort_by_cached_key(|a| (a.date.clone(), a.album.to_lowercase()));

    // what Tidal adds to an artist: to any whose id is known, else
    // only to those which the user follows
    let mut extras = Vec::new();
    if let Some(prefix) = &caps.tidal {
        let dir = if id.is_empty() { format!("{prefix}Artists/{}", tidal_segment(name)) } else { format!("{prefix}Artist/{id}") };
        if let Some(r) = soft(conn.run(&lsinfo(&dir)).await)? {
            extras = parse_entries(&r.pairs, &dir)
                .into_iter()
                .filter(|e| matches!(e, Entry::Node { label, .. } if ARTIST_EXTRAS.contains(&label.as_str())))
                .collect();
        }
    }

    // what Qobuz adds: the other kinds of releases
    let mut qobuz_extras = Vec::new();
    if let (Some(prefix), Some(qobuz_id)) = (&caps.qobuz, &qobuz_id) {
        let dir = format!("{prefix}Artist/{qobuz_id}");
        qobuz_extras = QOBUZ_ARTIST_EXTRAS.iter().map(|name| Entry::node(Node::Dir(format!("{dir}/{name}")), *name)).collect();
    }

    let mut entries = Vec::new();
    for (service, extras) in [(Service::Tidal, extras), (Service::Qobuz, qobuz_extras)] {
        if !extras.is_empty() {
            entries.push(Entry::Header(service.name().to_owned()));
            entries.extend(extras);
        }
    }
    if !entries.is_empty() {
        entries.push(Entry::Header(format!("Albums · {}", albums.len())));
    }
    entries.extend(albums.iter().map(|a| a.entry(false)));
    Ok(entries)
}

/// An album which is in more than one place (among the local music,
/// in Tidal, in Qobuz) is shown as one for each.
fn by_source(entries: Vec<Entry>) -> Vec<Entry> {
    let name = |e: &Entry| e.song().map_or("", |s| s.source().name());
    let mut names: Vec<&str> = Vec::new();
    for entry in &entries {
        if !names.contains(&name(entry)) {
            names.push(name(entry));
        }
    }
    if names.len() < 2 {
        return entries;
    }
    // the local music first, then the others as MPD gave them
    names.sort_by_key(|n| *n != Source::Local.name());

    let mut out = Vec::with_capacity(entries.len() + names.len());
    for wanted in names {
        let group: Vec<Entry> = entries.iter().filter(|e| name(e) == wanted).cloned().collect();
        out.push(Entry::Header(format!("{wanted} · {}", group.len())));
        out.extend(group);
    }
    out
}

async fn list(conn: &mut Conn, node: &Node, caps: &Caps) -> Result<Vec<Entry>, Error> {
    Ok(match node {
        Node::Root => parse_entries(&conn.run("lsinfo").await?.pairs, ""),
        Node::Dir(path) => parse_entries(&conn.run(&lsinfo(path)).await?.pairs, path),
        Node::Playlists => {
            let r = conn.run("listplaylists").await?;
            let mut names: Vec<&String> = r.pairs.iter().filter(|(k, _)| k == "playlist").map(|(_, v)| v).collect();
            names.sort_by_key(|n| n.to_lowercase());
            names.into_iter().map(|n| Entry::node(Node::Playlist(n.clone()), n.clone())).collect()
        }
        Node::Playlist(name) => parse_entries(&conn.run(&format!("listplaylistinfo {}", quote(name))).await?.pairs, ""),
        Node::Queue => parse_entries(&conn.run("playlistinfo").await?.pairs, ""),
        Node::Albums(command) => {
            let mut albums = parse_albums(&conn.run(&albums_command(command, caps)).await?.pairs);
            albums.sort_by_cached_key(|a| (a.artist.to_lowercase(), a.date.clone(), a.album.to_lowercase()));
            albums.iter().map(|a| a.entry(true)).collect()
        }
        Node::Album { artist, album, edition } => {
            let r = conn.run(&Node::album_command("find", artist, album, edition, caps)).await?;
            let mut entries = parse_entries(&r.pairs, "");
            if entries.is_empty() && !artist.is_empty() && !matches!(edition, Edition::Tidal(_)) {
                // e.g. a compilation, whose artist is not the one of its songs
                entries = parse_entries(&conn.run(&Node::album_command("find", "", album, edition, caps)).await?.pairs, "");
            }
            // an MPD which does not tell the editions apart gives them all
            by_source(entries)
        }
        Node::Artists(command) => {
            let r = conn.run(&artists_command(command, caps)).await?;
            parse_artists(&r.pairs).into_iter().map(|(name, id)| Entry::node(Node::Artist { name: name.clone(), id }, name)).collect()
        }
        Node::Artist { name, id } => artist(conn, name, id, caps).await?,
        Node::Search(query) => search(conn, query, caps).await?,
        Node::Searches => Vec::new(),
    })
}

/// Reads the response of `tidalfavorite list` or `qobuzfavorite list`.
fn favorite_ids(result: Result<Response, Error>, key: &str) -> Ids {
    match result {
        Ok(r) => Ids::Known(r.pairs.into_iter().filter(|(k, _)| k == key).map(|(_, v)| v).collect()),
        // an MPD without this service, or with an older plugin
        Err(Error::Ack { message })
            if message.contains("unknown command")
                || message.contains("No Tidal database")
                || message.contains("No Qobuz database")
                || message.contains("Unknown type") =>
        {
            Ids::Unsupported
        }
        Err(_) => Ids::Failed,
    }
}

/// Asks MPD for the favorites in one service.
async fn favorites(link: &mut Link, service: Service) -> Favorites {
    let command = format!("listplaylist {}", quote(service.favorites()));
    let uris = with!(link, |c| c.run(&command).await)
        .ok()
        .map(|r| r.pairs.into_iter().filter(|(k, _)| k == "file").map(|(_, v)| v).collect());

    let (album_key, artist_key) = match service {
        Service::Tidal => (ALBUM_ID, ARTIST_ID),
        Service::Qobuz => (QOBUZ_ALBUM_ID, QOBUZ_ARTIST_ID),
    };
    let list = format!("{}favorite list", service.command());
    let command = format!("{list} album");
    let albums = favorite_ids(with!(link, |c| c.run(&command).await), album_key);
    // an MPD which knows them knows the others
    if matches!(albums, Ids::Unsupported) {
        return Favorites { uris, albums, artists: Ids::Unsupported, mixes: Ids::Unsupported };
    }

    let command = format!("{list} artist");
    let artists = favorite_ids(with!(link, |c| c.run(&command).await), artist_key);
    let mixes = match service {
        Service::Tidal => favorite_ids(with!(link, |c| c.run("tidalfavorite list mix").await), MIX_ID),
        Service::Qobuz => Ids::Unsupported,
    };
    Favorites { uris, albums, artists, mixes }
}

/// Reads the response of `tidalid` or `qobuzid`.
fn resolved(response: Response) -> Result<(String, String), String> {
    response
        .pairs
        .into_iter()
        .find_map(|(key, id)| {
            let kind = match key.as_str() {
                ALBUM_ID | QOBUZ_ALBUM_ID => "album",
                ARTIST_ID | QOBUZ_ARTIST_ID => "artist",
                MIX_ID => "mix",
                "TIDAL_PLAYLISTID" | "QOBUZ_PLAYLISTID" => "playlist",
                _ => return None,
            };
            Some((kind.to_owned(), id))
        })
        .ok_or_else(|| "MPD did not tell what this is".to_owned())
}

async fn cover(link: &mut Link, uri: &str) -> Option<Arc<DynamicImage>> {
    let data = with!(link, |c| c.picture(uri).await).ok()??;
    tokio::task::spawn_blocking(move || {
        let image = image::load_from_memory(&data).ok()?;
        // more than any terminal pane can show
        Some(Arc::new(if image.width() > 1000 { image.thumbnail(1000, 1000) } else { image }))
    })
    .await
    .ok()?
}

async fn server(conn: &mut Conn) -> Result<Server, Error> {
    let outputs = parse_outputs(&conn.run("outputs").await?.pairs);
    let stats = conn.run("stats").await?.pairs;
    let replay_gain = soft(conn.run("replay_gain_status").await)?
        .and_then(|r| r.get("replay_gain_mode").map(str::to_owned))
        .unwrap_or_default();
    Ok(Server { outputs, stats, replay_gain })
}

pub async fn browse(id: usize, target: Target, mut jobs: UnboundedReceiver<Job>, events: UnboundedSender<Event>) {
    let mut link = Link { target, conn: None };

    while let Some(job) = jobs.recv().await {
        let event = match job {
            Job::List { node, caps } => {
                let result = with!(link, |c| list(c, &node, &caps).await).map_err(|e| e.to_string());
                Event::Listing { worker: Some(id), node, result }
            }
            Job::Cover { key, uri } => {
                let image = cover(&mut link, &uri).await;
                Event::Cover { worker: id, key, image }
            }
            Job::Picture { uri, name } => {
                let result = match with!(link, |c| c.picture(&uri).await) {
                    Ok(Some(data)) => crate::open::keep(&name, &data),
                    Ok(None) => Err("This song has no cover".to_owned()),
                    Err(e) => Err(e.to_string()),
                };
                Event::Picture { worker: id, result }
            }
            Job::Favorites => {
                let mut lists = Vec::new();
                for service in Service::ALL {
                    lists.push((service, favorites(&mut link, service).await));
                }
                Event::Favorites { worker: id, lists }
            }
            Job::Resolve { service, uri, label, page } => {
                let command = format!("{}id {}", service.command(), quote(&uri));
                let result = with!(link, |c| c.run(&command).await).map_err(|e| e.to_string()).and_then(resolved);
                Event::Resolved { worker: id, service, uri, label, page, result }
            }
            Job::Info { service, kind, id: what, key, song } => {
                let command = kind.command(service, &what);
                let result = with!(link, |c| c.run(&command).await).map(|r| r.pairs).map_err(|e| e.to_string());
                Event::ServiceInfo { worker: id, service, kind, key, song, result }
            }
            Job::Server => Event::Server { worker: id, server: with!(link, |c| server(c).await).ok() },
            Job::History { from } => {
                let command = format!("history {from}:{}", from + HISTORY_PAGE);
                let result = with!(link, |c| c.run(&command).await).map(|r| parse_history(&r.pairs)).map_err(|e| e.to_string());
                Event::History { worker: id, from, result }
            }
            Job::Library => Event::Library { worker: id, result: with!(link, |c| library(c).await).map_err(|e| e.to_string()) },
        };

        if events.send(event).is_err() {
            return;
        }
    }
}

async fn library(conn: &mut Conn) -> Result<Library, Error> {
    let stats = conn.run("stats").await?.pairs;
    let by_genre = conn.run("count group genre").await?.pairs;
    let by_date = conn.run("count group date").await?.pairs;
    Ok(Library::parse(&stats, &by_genre, &by_date))
}

async fn status(conn: &mut Conn) -> Result<(Status, Option<Song>), Error> {
    let mut status = Status::parse(&conn.run("status").await?.pairs);
    // with what each device is getting, where MPD tells
    if status.state != PlayState::Stop {
        status.outputs = soft(conn.run("outputs").await)?.map(|r| parse_outputs(&r.pairs)).unwrap_or_default();
    }
    let song = parse_entries(&conn.run("currentsong").await?.pairs, "")
        .into_iter()
        .find_map(|e| e.song().cloned());
    Ok((status, song))
}

async fn play_now(conn: &mut Conn, uri: &str) -> Result<(), Error> {
    let r = conn.run(&format!("addid {}", quote(uri))).await?;
    if let Some(id) = r.get("Id") {
        conn.run(&format!("playid {id}")).await?;
    }
    Ok(())
}

pub async fn control(target: Target, mut requests: UnboundedReceiver<Ctl>, events: UnboundedSender<Event>) {
    let mut link = Link { target, conn: None };

    while let Some(request) = requests.recv().await {
        let event = match request {
            Ctl::Run { commands, done } => match with!(link, |c| c.run_list(&commands).await) {
                Ok(_) => done.map(Event::Done),
                Err(e) => Some(Event::Failed(e.to_string())),
            },
            Ctl::PlayNow(uri) => {
                let result = with!(link, |c| play_now(c, &uri).await);
                result.err().map(|e| Event::Failed(e.to_string()))
            }
            Ctl::Status => match with!(link, |c| status(c).await) {
                Ok((status, song)) => Some(Event::Status(status, song)),
                // the connection state is reported by idle()
                Err(_) => None,
            },
            Ctl::Queue => {
                let result = with!(link, |c| list(c, &Node::Queue, &Caps::default()).await).map_err(|e| e.to_string());
                Some(Event::Listing { worker: None, node: Node::Queue, result })
            }
        };

        if let Some(event) = event {
            if events.send(event).is_err() {
                return;
            }
        }
    }
}

/// Reports everything which changes in MPD, and whether MPD is
/// reachable at all.
pub async fn idle(target: Target, events: UnboundedSender<Event>) {
    loop {
        let error = match Conn::connect(&target).await {
            Ok(mut conn) => 'link: {
                // an MPD which does not know these tags refuses the command
                let ids = match conn.run(&format!("count {}", filter(&[(ALBUM_ID, "==", "x")]))).await {
                    Ok(_) => true,
                    Err(Error::Ack { .. }) => false,
                    Err(e) => break 'link e,
                };
                // an id which Qobuz can not have: MPD does not ask it
                let qobuz_ids = match conn.run(&format!("count {}", filter(&[(QOBUZ_ALBUM_ID, "==", "-")]))).await {
                    Ok(_) => true,
                    Err(Error::Ack { .. }) => false,
                    Err(e) => break 'link e,
                };
                // the plugins which are configured, not the ones MPD was built with
                let services = match soft(conn.run("urlhandlers").await) {
                    Ok(handlers) => {
                        let pairs = handlers.map(|r| r.pairs).unwrap_or_default();
                        Service::ALL.into_iter().filter(|s| pairs.iter().any(|(k, v)| k == "handler" && v == s.scheme())).collect()
                    }
                    Err(e) => break 'link e,
                };
                // MPD lists only the commands which can be used now
                let commands = match soft(conn.run("commands").await) {
                    Ok(commands) => commands.map(|r| r.pairs).unwrap_or_default(),
                    Err(e) => break 'link e,
                };
                let has = |service| commands.iter().any(|(k, v)| k == "command" && v == verb(service));
                let (tidal_info, qobuz_info) = (has(Service::Tidal), has(Service::Qobuz));
                let history = commands.iter().any(|(k, v)| k == "command" && v == "history");
                if events.send(Event::Link(Ok(Linked { ids, qobuz_ids, tidal_info, qobuz_info, history, services }))).is_err() {
                    return;
                }
                loop {
                    match conn.idle("database update stored_playlist playlist player mixer options output").await {
                        Ok(changed) => {
                            if events.send(Event::Changed(changed)).is_err() {
                                return;
                            }
                        }
                        Err(e) => break e,
                    }
                }
            }
            Err(e) => e,
        };

        if events.send(Event::Link(Err(error.to_string()))).is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(pairs: &[(&str, &str)]) -> Response {
        Response { pairs: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), binary: Vec::new() }
    }

    #[test]
    fn what_a_directory_is() {
        let known = |key: &str| resolved(response(&[(key, "42")])).ok();
        assert_eq!(known("TIDAL_ALBUMID"), Some(("album".into(), "42".into())));
        assert_eq!(known("TIDAL_MIXID"), Some(("mix".into(), "42".into())));
        assert_eq!(known("QOBUZ_ALBUMID"), Some(("album".into(), "42".into())));
        assert_eq!(known("QOBUZ_ARTISTID"), Some(("artist".into(), "42".into())));
        assert_eq!(known("QOBUZ_PLAYLISTID"), Some(("playlist".into(), "42".into())));
        assert_eq!(known("file"), None);
    }

    #[test]
    fn favorites_of_a_service() {
        let ids = |result, key| match favorite_ids(result, key) {
            Ids::Known(ids) => ids.join(","),
            Ids::Unsupported => "unsupported".to_owned(),
            Ids::Failed => "failed".to_owned(),
        };
        let list = response(&[("QOBUZ_ALBUMID", "a1"), ("QOBUZ_ARTISTID", "7"), ("QOBUZ_ALBUMID", "b2")]);
        assert_eq!(ids(Ok(list), QOBUZ_ALBUM_ID), "a1,b2");
        assert_eq!(ids(Ok(response(&[])), ARTIST_ID), "");

        // an MPD which does not have the command, or not for this
        let ack = |message: &str| Err(Error::Ack { message: message.to_owned() });
        assert_eq!(ids(ack("unknown command \"qobuzfavorite\""), QOBUZ_ALBUM_ID), "unsupported");
        assert_eq!(ids(ack("No Qobuz database"), QOBUZ_ALBUM_ID), "unsupported");
        assert_eq!(ids(ack("Unknown type: mix"), MIX_ID), "unsupported");
        // Qobuz can not be reached: what was known stays
        assert_eq!(ids(ack("Failed to connect"), QOBUZ_ALBUM_ID), "failed");

        assert_eq!((Service::Qobuz.favorites(), Service::Qobuz.playlist_prefix()), ("Qobuz Favorites", "Qobuz: "));
        assert_eq!(format!("{}favorite", Service::Tidal.command()), "tidalfavorite");
    }
}
