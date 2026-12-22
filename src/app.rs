//! The state of the program and what the keys do.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use image::DynamicImage;
use image::imageops::FilterType;
use ratatui::layout::Size;
use ratatui_image::Resize;
use ratatui_image::picker::{Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use tokio::sync::mpsc::UnboundedSender;

use crate::lyrics::Lyrics;
use crate::meter_art::MeterArt;
use crate::meta::{AlbumInfo, ArtistInfo};
use crate::streaming::Kind;
use crate::model::{Caps, Edition, Entry, Node, PlayState, Query, Scope, Server, Service, Song, Status};
use crate::mpd::quote;
use crate::vu::Meter;
use crate::worker::{Ctl, Event, Ids, Job, ProtoKey};

/// Do not load previews while the cursor is still moving.
const SETTLE: Duration = Duration::from_millis(120);
/// Albums and artists cost Tidal more than a directory does.
const SETTLE_HEAVY: Duration = Duration::from_millis(350);

const MAX_COVERS: usize = 48;
const MAX_LISTINGS: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Queue,
    Library,
    Albums,
    Artists,
    /// Only with an MPD which is configured for Tidal.
    Tidal,
    /// Only with an MPD which is configured for Qobuz.
    Qobuz,
    Playlists,
    Search,
    Lyrics,
    Info,
    Server,
    /// What was played and what is in the library.
    Stats,
}

impl Tab {
    /// All there are; [`App::tabs`] tells the ones of this MPD.
    pub const ALL: [Tab; 12] = [
        Tab::Queue,
        Tab::Library,
        Tab::Albums,
        Tab::Artists,
        Tab::Tidal,
        Tab::Qobuz,
        Tab::Playlists,
        Tab::Search,
        Tab::Lyrics,
        Tab::Info,
        Tab::Server,
        Tab::Stats,
    ];

    /// The keys which open the tabs that are shown, in their order.
    /// With both services there is one tab more than keys: the last
    /// one is reached with Tab.
    const KEYS: [char; 10] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0'];

    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    pub fn title(self) -> &'static str {
        ["Queue", "Library", "Albums", "Artists", "Tidal", "Qobuz", "Playlists", "Search", "Lyrics", "Info", "Server", "Stats"][self.index()]
    }

    /// The service whose library it shows.
    pub fn service(self) -> Option<Service> {
        match self {
            Tab::Tidal => Some(Service::Tidal),
            Tab::Qobuz => Some(Service::Qobuz),
            _ => None,
        }
    }

    pub fn of(service: Service) -> Tab {
        match service {
            Service::Tidal => Tab::Tidal,
            Service::Qobuz => Tab::Qobuz,
        }
    }

    /// Does it show lists which one can walk into?
    pub fn browses(self) -> bool {
        matches!(self, Tab::Library | Tab::Albums | Tab::Artists | Tab::Tidal | Tab::Qobuz | Tab::Playlists | Tab::Search)
    }
}

/// The choice after (or before) this one, around the end.
fn turn<T: Copy + PartialEq>(choices: &[T], now: T, back: bool) -> T {
    let Some(at) = choices.iter().position(|c| *c == now) else {
        return choices.first().copied().unwrap_or(now);
    };
    choices[(at + if back { choices.len() - 1 } else { 1 }) % choices.len()]
}

pub enum Input {
    Search,
    /// Narrow the list which is shown.
    Filter,
    SaveQueue,
    Rename(String),
    /// A new playlist with these songs.
    NewPlaylist(Vec<String>),
}

pub enum Mode {
    Normal,
    Input { kind: Input, text: String },
    /// The search with one field for each tag.
    Form { query: Query, field: usize },
    Confirm(Confirm),
    /// Choosing a playlist for these songs.
    Pick { uris: Vec<String>, sel: usize },
    Help,
}

pub enum Confirm {
    ClearQueue,
    RemoveFromPlaylist { name: String, index: usize, title: String },
    DeletePlaylist(String),
}

pub enum View {
    Loading,
    Ready(Arc<Vec<Entry>>),
    Failed(String),
}

/// Something which was looked up elsewhere.
pub enum Found<T> {
    Loading,
    Ready(Arc<T>),
    Missing,
    Failed(String),
}

/// How long to wait before asking again for what could not be looked
/// up, after this number of failures in a row.
fn info_patience(failures: u32) -> Duration {
    Duration::from_secs(match failures {
        0 | 1 => 30,
        2 => 60,
        3 => 120,
        _ => 300,
    })
}

/// By a key; `None` while loading.
type Lookups<T> = HashMap<String, Option<Result<Option<Arc<T>>, String>>>;

fn found<T>(map: &Lookups<T>, key: &str) -> Found<T> {
    match map.get(key) {
        None | Some(None) => Found::Loading,
        Some(Some(Ok(Some(value)))) => Found::Ready(value.clone()),
        Some(Some(Ok(None))) => Found::Missing,
        Some(Some(Err(message))) => Found::Failed(message.clone()),
    }
}

/// What the Info tab is about.
pub struct Subject {
    pub song: Song,
    /// Chosen with `i`, as opposed to the song which is playing.
    pub pinned: bool,
}

impl Subject {
    /// Each edition of an album in Tidal or Qobuz is an album of its own.
    pub fn album_key(&self) -> Option<String> {
        (!self.song.album.is_empty())
            .then(|| format!("{}\u{1f}{}\u{1f}{}", self.song.main_artist(), self.song.album, self.song.ids().map_or("", |ids| ids.1)))
    }

    /// Tidal and Qobuz know who did what in each of their tracks.
    pub fn credits_key(&self) -> Option<String> {
        Service::of_uri(&self.song.uri).map(|_| self.song.uri.clone())
    }

    pub fn artist_key(&self) -> Option<String> {
        Some(self.song.main_artist().to_owned()).filter(|a| !a.is_empty())
    }
}

/// A line of the Server tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerRow {
    Output(u32),
    ReplayGain,
    Crossfade,
    Update,
}

pub struct Toast {
    pub text: String,
    pub error: bool,
    until: Instant,
}

/// The favorites in one streaming service, as far as MPD has told
/// them.
struct Shelf {
    /// The favorite tracks, in the order of the stored playlist which
    /// contains them; `None`: this MPD has none.
    tracks: Option<Vec<String>>,
    /// The ids of the favorite albums and artists; `None` if MPD has
    /// not told them (yet).
    albums: Option<HashSet<String>>,
    artists: Option<HashSet<String>>,
    /// The same for the mixes which were saved (in Tidal).
    mixes: Option<HashSet<String>>,
    /// Does MPD have the command which tells and changes them?
    ids: bool,
    /// Does that command know mixes?
    mix_ids: bool,
}

impl Shelf {
    fn new() -> Self {
        // assumed until MPD says that it does not know the command
        Shelf { tracks: None, albums: None, artists: None, mixes: None, ids: true, mix_ids: true }
    }

    /// The favorites of this kind (`album`, `artist`, `mix`), if they
    /// are known.
    fn ids_of(&self, kind: &str) -> Option<&HashSet<String>> {
        match kind {
            "album" => self.albums.as_ref(),
            "artist" => self.artists.as_ref(),
            "mix" => self.mixes.as_ref(),
            _ => None,
        }
    }

    /// Takes what MPD has told.  `false`: some of it could not be
    /// loaded, and is to be asked for again.
    fn take(&mut self, list: crate::worker::Favorites) -> bool {
        let mut complete = true;
        self.tracks = list.uris;
        match list.mixes {
            Ids::Known(ids) => {
                self.mix_ids = true;
                self.mixes = Some(ids.into_iter().collect());
            }
            Ids::Unsupported => {
                self.mix_ids = false;
                self.mixes = None;
            }
            Ids::Failed => complete = false,
        }
        for (ids, set) in [(list.albums, &mut self.albums), (list.artists, &mut self.artists)] {
            match ids {
                Ids::Known(ids) => {
                    self.ids = true;
                    *set = Some(ids.into_iter().collect());
                }
                Ids::Unsupported => {
                    self.ids = false;
                    *set = None;
                }
                Ids::Failed => complete = false,
            }
        }
        complete
    }
}

/// Why this can not be a favorite in this service.
fn only_these(service: Service) -> &'static str {
    match service {
        Service::Tidal => "Only albums, artists and mixes of Tidal can be favorites",
        Service::Qobuz => "Only albums and artists of Qobuz can be favorites",
    }
}

struct Worker {
    jobs: UnboundedSender<Job>,
    busy: bool,
}

pub struct App {
    /// The name of the server.
    pub label: String,
    pub tab: Tab,
    /// Where L and i return to.
    last_tab: Tab,
    /// For each tab, the lists from its first one to the one shown.
    paths: [Vec<Node>; Tab::ALL.len()],
    sel: HashMap<Node, usize>,
    cache: HashMap<Node, Result<Arc<Vec<Entry>>, String>>,
    inflight: HashSet<Node>,
    stale: HashSet<Node>,
    labels: HashMap<Node, String>,
    /// What was typed to narrow a list, and what is left of the list.
    filters: HashMap<Node, String>,
    shown: HashMap<Node, Arc<Vec<Entry>>>,

    pub status: Option<Status>,
    pub current: Option<Song>,
    last_sync: Instant,
    /// When to ask for the status once more: an output opens a moment
    /// after MPD tells that the song has changed.
    resync: Option<Instant>,

    /// The favorites in each service, in the order of
    /// [`Service::ALL`].
    shelves: [Shelf; 2],
    /// The favorite tracks of all services.
    favorite_set: HashSet<String>,
    favorites_wanted: bool,
    /// What directories of the services are, as far as MPD was
    /// asked: the kind (`album`, `artist`, `mix`, `playlist`) and
    /// the id.
    resolved: HashMap<String, (String, String)>,
    /// Directories to ask MPD about: the service, the path, the
    /// label, and whether it is the list on the screen.
    resolve_wanted: VecDeque<(Service, String, String, bool)>,
    /// When to ask for the favorites again after that has failed.
    favorites_retry: Option<Instant>,

    covers: HashMap<String, Option<Arc<DynamicImage>>>,
    cover_order: VecDeque<String>,
    cover_inflight: HashSet<String>,
    protos: HashMap<ProtoKey, Option<Protocol>>,
    proto_used: HashSet<ProtoKey>,

    /// By the URI of the song.
    lyrics: Lookups<Lyrics>,
    album_info: Lookups<AlbumInfo>,
    artist_info: Lookups<ArtistInfo>,
    /// Who did what in a track of Tidal or Qobuz, by the URI of the song.
    track_info: Lookups<Vec<(String, String)>>,
    /// What to ask Tidal or Qobuz for the Info and Lyrics tabs: the
    /// kind, the id, and the key and the song of the lookup.
    info_wanted: VecDeque<(Service, Kind, String, String, Song)>,
    /// A cover to show in its full size: the song, and a name for
    /// the file.
    picture_wanted: Option<(String, String)>,
    /// Whom the lookups of the Info tab are asking, by their slot.
    info_asking: HashMap<String, &'static str>,
    /// For what could not be looked up: how often in a row, and when
    /// to ask again.
    info_retry: HashMap<String, (u32, Instant)>,
    pinned: Option<Song>,
    pub info_scroll: u16,
    lang: String,

    pub server: Option<Server>,
    pub server_sel: usize,
    server_wanted: bool,

    /// The Stats tab, and the images of its charts.
    pub stats: crate::stats::View,
    pub charts: Vec<MeterArt>,

    pub meter: Option<Meter>,
    /// The meter as an image, where the terminal shows images.
    pub art: MeterArt,
    /// The cover of the main screen, which moves when asked to.
    pub moving: crate::moves::Moving,
    /// Show the meter in the Queue and Lyrics tabs.
    pub show_vu: bool,

    searches: Vec<Query>,
    pub mode: Mode,
    pub toast: Option<Toast>,
    pub online: bool,
    pub link_error: String,
    pub picker: Picker,

    last_move: Instant,
    /// The cursor in the queue stays on the song which is playing
    /// until the user moves it.
    follow_playing: bool,
    /// Where the libraries of the streaming services are, and
    /// whether MPD knows the ids of Tidal's albums and artists.
    pub caps: Caps,
    /// The streaming services which MPD is configured to play.
    configured: Vec<Service>,
    probes: Vec<Node>,
    probing: HashSet<Node>,

    workers: Vec<Worker>,
    ctl: UnboundedSender<Ctl>,
    events: UnboundedSender<Event>,

    /// The way to tell the desktop what plays, see [`crate::mpris`].
    pub desktop: Option<crate::mpris::Handle>,
    /// The cover which the desktop has been given.
    desktop_cover: Option<String>,

    pub dirty: bool,
    pub quit: bool,
    pub ticks: u64,
}

impl App {
    pub fn new(
        label: String,
        picker: Picker,
        meter: Option<Meter>,
        jobs: Vec<UnboundedSender<Job>>,
        ctl: UnboundedSender<Ctl>,
        events: UnboundedSender<Event>,
    ) -> App {
        let mut cache = HashMap::new();
        cache.insert(Node::Searches, Ok(Arc::new(Vec::new())));

        let mut paths: [Vec<Node>; Tab::ALL.len()] = Default::default();
        paths[Tab::Queue.index()] = vec![Node::Queue];
        paths[Tab::Library.index()] = vec![Node::Root];
        paths[Tab::Albums.index()] = vec![Node::all_albums()];
        paths[Tab::Artists.index()] = vec![Node::all_artists()];
        paths[Tab::Playlists.index()] = vec![Node::Playlists];
        paths[Tab::Search.index()] = vec![Node::Searches];

        App {
            label,
            // the program opens with what is playing
            tab: Tab::Queue,
            last_tab: Tab::Queue,
            paths,
            sel: HashMap::new(),
            cache,
            inflight: HashSet::new(),
            stale: HashSet::new(),
            labels: HashMap::new(),
            filters: HashMap::new(),
            shown: HashMap::new(),
            status: None,
            current: None,
            last_sync: Instant::now(),
            resync: None,
            shelves: [Shelf::new(), Shelf::new()],
            favorite_set: HashSet::new(),
            favorites_wanted: true,
            resolved: HashMap::new(),
            resolve_wanted: VecDeque::new(),
            favorites_retry: None,
            covers: HashMap::new(),
            cover_order: VecDeque::new(),
            cover_inflight: HashSet::new(),
            protos: HashMap::new(),
            proto_used: HashSet::new(),
            lyrics: HashMap::new(),
            album_info: HashMap::new(),
            artist_info: HashMap::new(),
            track_info: HashMap::new(),
            info_wanted: VecDeque::new(),
            picture_wanted: None,
            info_asking: HashMap::new(),
            info_retry: HashMap::new(),
            pinned: None,
            info_scroll: 0,
            lang: crate::meta::language(),
            server: None,
            server_sel: 0,
            server_wanted: true,
            stats: crate::stats::View::default(),
            charts: Vec::new(),
            moving: crate::moves::Moving::new(&MeterArt::new(&picker, true), crate::moves::Move::Still),
            art: MeterArt::new(&picker, true),
            meter,
            show_vu: true,
            searches: Vec::new(),
            mode: Mode::Normal,
            toast: None,
            online: false,
            link_error: String::new(),
            picker,
            last_move: Instant::now(),
            follow_playing: true,
            caps: Caps::default(),
            configured: Vec::new(),
            probes: Vec::new(),
            probing: HashSet::new(),
            workers: jobs.into_iter().map(|jobs| Worker { jobs, busy: false }).collect(),
            ctl,
            events,
            desktop: None,
            desktop_cover: None,
            dirty: true,
            quit: false,
            ticks: 0,
        }
    }

    // ---- reading the state -------------------------------------------

    /// The lists of this tab, from its first one to the one shown.
    pub fn path(&self) -> &[Node] {
        &self.paths[self.tab.index()]
    }

    /// The list which the cursor is in, if this tab has one.
    pub fn node(&self) -> Option<&Node> {
        self.path().last()
    }

    pub fn view(&self, node: &Node) -> View {
        match self.cache.get(node) {
            Some(Ok(_)) => View::Ready(self.entries(node).unwrap_or_default()),
            Some(Err(message)) => View::Failed(message.clone()),
            None => View::Loading,
        }
    }

    /// Everything in this list, whatever the filter says.
    fn all_entries(&self, node: &Node) -> Option<Arc<Vec<Entry>>> {
        self.cache.get(node)?.as_ref().ok().cloned()
    }

    /// What is shown of this list.
    pub fn entries(&self, node: &Node) -> Option<Arc<Vec<Entry>>> {
        if self.filters.contains_key(node) {
            if let Some(shown) = self.shown.get(node) {
                return Some(shown.clone());
            }
        }
        self.all_entries(node)
    }

    pub fn filter_of(&self, node: &Node) -> Option<&str> {
        self.filters.get(node).map(String::as_str)
    }

    pub fn selected_index(&self, node: &Node) -> usize {
        let Some(entries) = self.entries(node).filter(|e| !e.is_empty()) else {
            return 0;
        };
        let index = self.sel.get(node).copied().unwrap_or(0).min(entries.len() - 1);
        if !entries[index].is_header() {
            return index;
        }
        // the cursor is never on a header
        (index..entries.len())
            .chain((0..index).rev())
            .find(|i| !entries[*i].is_header())
            .unwrap_or(index)
    }

    pub fn selected(&self) -> Option<Entry> {
        let node = self.node()?;
        self.entries(node)?.get(self.selected_index(node)).filter(|e| !e.is_header()).cloned()
    }

    /// The song which the keys for songs apply to.
    fn selected_song(&self) -> Option<Song> {
        match self.tab {
            Tab::Lyrics | Tab::Server | Tab::Stats => self.current.clone(),
            Tab::Info => self.subject().map(|s| s.song),
            _ => self.selected()?.song().cloned(),
        }
    }

    pub fn is_favorite(&self, uri: &str) -> bool {
        self.favorite_set.contains(uri)
    }

    fn shelf(&self, service: Service) -> &Shelf {
        &self.shelves[service as usize]
    }

    /// Is this album, artist or mix a favorite in its service?
    pub fn is_favorite_node(&self, node: &Node) -> bool {
        let has = |service: Service, kind: &str, id: &str| self.shelf(service).ids_of(kind).is_some_and(|f| f.contains(id));
        match node {
            Node::Album { edition: Edition::Tidal(id), .. } => has(Service::Tidal, "album", id),
            Node::Album { edition: Edition::Qobuz(id), .. } => has(Service::Qobuz, "album", id),
            Node::Artist { .. } => Service::ALL.into_iter().any(|s| self.artist_id(s, node).is_some_and(|id| has(s, "artist", &id))),
            Node::Dir(path) => match (self.resolved.get(path), self.service_of_dir(path)) {
                (Some((kind, id)), Some(service)) => has(service, kind, id),
                // everything in these directories is a favorite
                _ => self.collection(path).is_some(),
            },
            _ => false,
        }
    }

    /// If this directory is in one of the lists of favorites of a
    /// service: which kind of favorite is it?
    fn collection(&self, path: &str) -> Option<&'static str> {
        let service = self.service_of_dir(path)?;
        let (list, name) = path.strip_prefix(self.caps.prefix(service)?)?.split_once('/')?;
        if name.contains('/') {
            return None;
        }
        match list {
            "Albums" => Some("album"),
            "Artists" => Some("artist"),
            "Mixes & Radio" if service == Service::Tidal => Some("mix"),
            _ => None,
        }
    }

    /// The service which this directory is in (but not its library
    /// itself).
    fn service_of_dir(&self, path: &str) -> Option<Service> {
        Service::ALL
            .into_iter()
            .find(|s| self.caps.prefix(*s).is_some_and(|prefix| path.len() > prefix.len() && path.starts_with(prefix)))
    }

    /// What a service calls this artist.  If the artist was opened by
    /// name, the directories which the service adds to the list tell.
    fn artist_id(&self, service: Service, node: &Node) -> Option<String> {
        let Node::Artist { id, .. } = node else {
            return None;
        };
        // an artist is opened by what Tidal calls them
        if service == Service::Tidal && !id.is_empty() {
            return Some(id.clone());
        }

        let prefix = format!("{}Artist/", self.caps.prefix(service)?);
        self.all_entries(node)?.iter().find_map(|e| match e {
            Entry::Node { node: Node::Dir(path), .. } => {
                let id = path.strip_prefix(&prefix)?.split('/').next()?;
                (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_owned())
            }
            _ => None,
        })
    }

    /// The service in which this artist can be a favorite, and what
    /// it calls them: the service of this tab first.
    fn artist_in_service(&self, node: &Node) -> Option<(Service, String)> {
        let mut services = Service::ALL.to_vec();
        services.sort_by_key(|s| self.tab.service() != Some(*s));
        services.into_iter().find_map(|s| Some((s, self.artist_id(s, node)?)))
    }

    pub fn has_tidal(&self) -> bool {
        self.caps.tidal.is_some() || self.shelf(Service::Tidal).tracks.is_some()
    }

    /// The streaming services of this MPD: the ones it is configured
    /// to play, and those whose library is there.
    pub fn services(&self) -> Vec<Service> {
        Service::ALL
            .into_iter()
            .filter(|s| self.configured.contains(s) || self.caps.prefix(*s).is_some() || (*s == Service::Tidal && self.has_tidal()))
            .collect()
    }

    /// Was the library of this service found among the directories?
    pub fn has_library(&self, service: Service) -> bool {
        self.caps.prefix(service).is_some()
    }

    /// The services whose library has not been found (yet).
    fn missing(&self) -> Vec<Service> {
        self.configured.iter().copied().filter(|s| !self.has_library(*s)).collect()
    }

    /// Is the library of this service still being looked for?
    pub fn looking_for(&self, service: Service) -> bool {
        self.missing().contains(&service) && (self.needs_root() || !self.probes.is_empty() || !self.probing.is_empty())
    }

    /// Is the top of the database not known, or out of date?
    fn needs_root(&self) -> bool {
        !self.cache.contains_key(&Node::Root) || self.stale.contains(&Node::Root) || self.inflight.contains(&Node::Root)
    }

    /// The tabs of this MPD: a service which it does not have has none.
    pub fn tabs(&self) -> Vec<Tab> {
        let services = self.services();
        Tab::ALL.into_iter().filter(|t| t.service().is_none_or(|s| services.contains(&s))).collect()
    }

    /// The key which opens this tab, if there is one.
    pub fn tab_key(&self, tab: Tab) -> Option<char> {
        if tab == Tab::Stats {
            // its own key, like Lyrics and Info have: the digits are used up
            return Some('T');
        }
        self.tabs().iter().position(|t| *t == tab).and_then(|i| Tab::KEYS.get(i)).copied()
    }

    /// Where one can search.
    pub fn scopes(&self) -> Vec<Scope> {
        Scope::choices(&self.services())
    }

    /// The tab after (or before) this one.
    fn neighbor(&self, back: bool) -> Tab {
        let tabs = self.tabs();
        let at = tabs.iter().position(|t| *t == self.tab).unwrap_or(0);
        tabs[(at + if back { tabs.len() - 1 } else { 1 }) % tabs.len()]
    }

    pub fn playlists(&self) -> View {
        self.view(&Node::Playlists)
    }

    pub fn label_of(&self, node: &Node) -> String {
        if let Some(label) = self.labels.get(node) {
            return label.clone();
        }
        match node {
            Node::Root => "Library".to_owned(),
            Node::Queue => "Queue".to_owned(),
            Node::Dir(path) => path.rsplit('/').next().unwrap_or(path).to_owned(),
            Node::Playlists => "Playlists".to_owned(),
            Node::Playlist(name) => name.clone(),
            Node::Albums(_) => "Albums".to_owned(),
            Node::Album { album, .. } => album.clone(),
            Node::Artists(_) => "Artists".to_owned(),
            Node::Artist { name, .. } => name.clone(),
            Node::Searches => "Search".to_owned(),
            Node::Search(query) => format!("“{}”", query.label()),
        }
    }

    /// The cover to show next to the list: its name and a song which
    /// has it.
    pub fn preview_cover(&self) -> Option<(String, String)> {
        let song = match self.selected()? {
            Entry::Song(song) => song,
            Entry::Node { node, .. } => self.all_entries(&node)?.iter().find_map(|e| e.song().cloned())?,
            Entry::Header(_) => return None,
        };
        Some((song.cover_key(), song.uri))
    }

    pub fn playing_cover(&self) -> Option<(String, String)> {
        let song = self.current.as_ref()?;
        Some((song.cover_key(), song.uri.clone()))
    }

    /// Is this cover known to be missing (as opposed to not loaded yet)?
    /// The picture of a cover, if it has come.
    pub fn cover_image(&self, key: &str) -> Option<Arc<DynamicImage>> {
        self.covers.get(key).cloned().flatten()
    }

    pub fn cover_missing(&self, key: &str) -> bool {
        matches!(self.covers.get(key), Some(None))
    }

    pub fn lyrics(&self) -> Found<Lyrics> {
        match &self.current {
            Some(song) => found(&self.lyrics, &song.uri),
            None => Found::Loading,
        }
    }

    pub fn subject(&self) -> Option<Subject> {
        match &self.pinned {
            Some(song) => Some(Subject { song: song.clone(), pinned: true }),
            None => self.current.clone().map(|song| Subject { song, pinned: false }),
        }
    }

    pub fn album_info(&self, key: &str) -> Found<AlbumInfo> {
        found(&self.album_info, key)
    }

    pub fn track_credits(&self, key: &str) -> Found<Vec<(String, String)>> {
        found(&self.track_info, key)
    }

    /// Whom the lookup for this album (`album\tKEY`) or artist
    /// (`artist\tKEY`) is asking.
    pub fn asking(&self, slot: &str) -> &'static str {
        self.info_asking.get(slot).copied().unwrap_or("MusicBrainz")
    }

    pub fn artist_info(&self, key: &str) -> Found<ArtistInfo> {
        found(&self.artist_info, key)
    }

    pub fn server_rows(&self) -> Vec<ServerRow> {
        let mut rows: Vec<ServerRow> = self.server.iter().flat_map(|s| s.outputs.iter()).map(|o| ServerRow::Output(o.id)).collect();
        rows.extend([ServerRow::ReplayGain, ServerRow::Crossfade, ServerRow::Update]);
        rows
    }

    /// Is the meter on the screen?
    pub fn meter_visible(&self) -> bool {
        self.show_vu && matches!(self.tab, Tab::Queue | Tab::Lyrics)
    }

    // ---- covers --------------------------------------------------------

    /// Finds the image which can be drawn into this number of cells
    /// right now, and orders the exact one if it does not exist yet.
    pub fn prepare_proto(&mut self, key: &str, cols: u16, rows: u16) -> Option<ProtoKey> {
        if cols == 0 || rows == 0 {
            return None;
        }

        let exact = (key.to_owned(), cols, rows);
        self.proto_used.insert(exact.clone());

        if !self.protos.contains_key(&exact) {
            if let Some(Some(image)) = self.covers.get(key) {
                self.protos.insert(exact.clone(), None);
                let (image, picker, events, pk) = (image.clone(), self.picker.clone(), self.events.clone(), exact.clone());
                tokio::task::spawn_blocking(move || {
                    let proto = if picker.protocol_type() == ProtocolType::Iterm2 {
                        let font = picker.font_size();
                        crate::iterm::cover(&image, cols, rows, (font.width, font.height), picker.tmux_detected())
                    } else {
                        picker.new_protocol((*image).clone(), Size::new(cols, rows), Resize::Scale(Some(FilterType::Triangle))).ok()
                    };
                    let _ = events.send(Event::Proto(pk, proto));
                });
            }
        }

        if matches!(self.protos.get(&exact), Some(Some(_))) {
            return Some(exact);
        }

        // meanwhile, a smaller one is better than nothing
        let other = self
            .protos
            .iter()
            .filter(|(k, v)| k.0 == key && v.is_some() && k.1 <= cols && k.2 <= rows)
            .max_by_key(|(k, _)| k.1)
            .map(|(k, _)| k.clone())?;
        self.proto_used.insert(other.clone());
        Some(other)
    }

    pub fn proto(&self, key: &ProtoKey) -> Option<&Protocol> {
        self.protos.get(key)?.as_ref()
    }

    pub fn end_frame(&mut self) {
        if self.protos.len() > 8 {
            let used = &self.proto_used;
            self.protos.retain(|k, _| used.contains(k));
        }
        self.proto_used.clear();
    }

    // ---- loading -------------------------------------------------------

    fn needs(&self, node: &Node) -> bool {
        !matches!(node, Node::Queue | Node::Searches)
            && !self.inflight.contains(node)
            && (!self.cache.contains_key(node) || self.stale.contains(node))
    }

    fn preview_node(&self) -> Option<Node> {
        match self.selected()? {
            Entry::Node { node, .. } => Some(node),
            _ => None,
        }
    }

    fn settled(&self, node: Option<&Node>) -> bool {
        let wait = match node {
            Some(Node::Album { .. } | Node::Artist { .. }) => SETTLE_HEAVY,
            _ => SETTLE,
        };
        self.last_move.elapsed() >= wait
    }

    fn next_job(&mut self) -> Option<Job> {
        // the user is waiting for this
        if let Some((service, uri, label, page)) = self.resolve_wanted.pop_front() {
            return Some(Job::Resolve { service, uri, label, page });
        }
        if let Some((uri, name)) = self.picture_wanted.take() {
            return Some(Job::Picture { uri, name });
        }
        if let Some((service, kind, id, key, song)) = self.info_wanted.pop_front() {
            return Some(Job::Info { service, kind, id, key, song: Box::new(song) });
        }

        if let Some(node) = self.path().iter().rev().find(|n| self.needs(n)).cloned() {
            return Some(self.list_job(node));
        }

        let preview = self.preview_node();
        if self.tab != Tab::Queue && self.settled(preview.as_ref()) {
            if let Some(node) = preview.filter(|n| self.needs(n)) {
                return Some(self.list_job(node));
            }
        }

        if self.settled(None) {
            let subject = self.subject().filter(|_| self.tab == Tab::Info).map(|s| (s.song.cover_key(), s.song.uri));
            for (key, uri) in [self.preview_cover(), self.playing_cover(), subject].into_iter().flatten() {
                if !self.covers.contains_key(&key) && self.cover_inflight.insert(key.clone()) {
                    return Some(Job::Cover { key, uri });
                }
            }
        }

        if matches!(self.mode, Mode::Pick { .. }) && self.needs(&Node::Playlists) {
            return Some(self.list_job(Node::Playlists));
        }

        if self.favorites_retry.is_some_and(|at| Instant::now() >= at) {
            self.favorites_retry = None;
            self.favorites_wanted = true;
        }
        if self.favorites_wanted {
            self.favorites_wanted = false;
            return Some(Job::Favorites);
        }

        if self.server_wanted && self.tab == Tab::Server {
            self.server_wanted = false;
            return Some(Job::Server);
        }

        if self.tab == Tab::Stats {
            if self.caps.history && self.stats.wanted && !self.stats.loading {
                self.stats.wanted = false;
                self.stats.loading = true;
                return Some(Job::History { from: self.stats.plays.len() });
            }
            if self.stats.library_wanted {
                self.stats.library_wanted = false;
                return Some(Job::Library);
            }
        }

        // where are Tidal and Qobuz?
        if !self.missing().is_empty() {
            if self.needs(&Node::Root) {
                return Some(self.list_job(Node::Root));
            }
            while let Some(node) = self.probes.pop() {
                if self.needs(&node) {
                    self.probing.insert(node.clone());
                    return Some(self.list_job(node));
                }
            }
        }

        None
    }

    fn list_job(&mut self, node: Node) -> Job {
        self.inflight.insert(node.clone());
        self.stale.remove(&node);
        Job::List { node, caps: self.caps.clone() }
    }

    /// Gives the idle workers something to do.
    pub fn pump(&mut self) {
        self.load_lyrics();
        self.load_info();

        if !self.online {
            return;
        }

        while let Some(i) = self.workers.iter().position(|w| !w.busy) {
            let Some(job) = self.next_job() else {
                return;
            };
            self.workers[i].busy = true;
            let _ = self.workers[i].jobs.send(job);
        }
    }

    /// Asks for the lyrics of the song which is playing, but only
    /// while they are on the screen: nobody else needs to know what
    /// is being played.
    fn load_lyrics(&mut self) {
        if self.tab != Tab::Lyrics {
            return;
        }
        let Some(song) = self.current.clone() else {
            return;
        };
        if self.lyrics.contains_key(&song.uri) {
            return;
        }

        if self.lyrics.len() > 60 {
            self.lyrics.clear();
        }
        self.lyrics.insert(song.uri.clone(), None);
        // Tidal has the lyrics of many of its songs
        if self.caps.tidal_info && Service::of_uri(&song.uri) == Some(Service::Tidal) {
            self.info_wanted.push_back((Service::Tidal, Kind::Lyrics, song.uri.clone(), song.uri.clone(), song));
        } else {
            self.ask_world_lyrics(song);
        }
    }

    /// Asks lrclib.net for the lyrics of a song.
    fn ask_world_lyrics(&mut self, song: Song) {
        let events = self.events.clone();
        tokio::task::spawn_blocking(move || {
            let result = crate::lyrics::fetch(&song);
            let _ = events.send(Event::Lyrics(song.uri, result));
        });
    }

    /// Asks MusicBrainz and Wikipedia about the album and the artist,
    /// Is it time to ask again for what failed?
    fn info_due(&self, slot: &str) -> bool {
        self.info_retry.get(slot).is_none_or(|(_, at)| Instant::now() >= *at)
    }

    /// Keeps count of the lookups which fail, to ask again later.
    fn info_done(&mut self, slot: String, failed: bool) {
        if failed {
            let entry = self.info_retry.entry(slot).or_insert((0, Instant::now()));
            entry.0 += 1;
            entry.1 = Instant::now() + info_patience(entry.0);
        } else {
            self.info_retry.remove(&slot);
        }
    }

    /// but only while the Info tab is open.
    fn load_info(&mut self) {
        if self.tab != Tab::Info {
            return;
        }
        let Some(subject) = self.subject() else {
            return;
        };
        let song = subject.song.clone();

        // what failed is asked again after a while: MusicBrainz is
        // busy quite often, and not for long
        if let Some(key) = subject.album_key().filter(|k| matches!(self.album_info.get(k), Some(Some(Err(_)))))
            && self.info_due(&format!("album\t{key}"))
        {
            self.album_info.remove(&key);
            self.dirty = true;
        }
        if let Some(key) = subject.artist_key().filter(|k| matches!(self.artist_info.get(k), Some(Some(Err(_)))))
            && self.info_due(&format!("artist\t{key}"))
        {
            self.artist_info.remove(&key);
            self.dirty = true;
        }

        // Tidal and Qobuz know their own music by its ids, where MPD
        // can ask them; the rest is looked up by name
        let (service, album_id, artist_id) = match song.ids().filter(|ids| self.caps.info(ids.0)) {
            Some((service, album, artist)) => (Some(service), album.to_owned(), artist.to_owned()),
            None => (None, String::new(), String::new()),
        };

        if let Some(key) = subject.album_key().filter(|k| !self.album_info.contains_key(k)) {
            self.album_info.insert(key.clone(), None);
            match service.filter(|_| !album_id.is_empty()) {
                Some(service) => {
                    self.info_asking.insert(format!("album\t{key}"), service.name());
                    self.info_wanted.push_back((service, Kind::Album, album_id, key, song.clone()));
                }
                None => self.ask_world_album(key, song.clone()),
            }
        }

        if let Some(key) = subject.artist_key().filter(|k| !self.artist_info.contains_key(k)) {
            self.artist_info.insert(key.clone(), None);
            match service.filter(|_| !artist_id.is_empty()) {
                Some(service) => {
                    self.info_asking.insert(format!("artist\t{key}"), service.name());
                    self.info_wanted.push_back((service, Kind::Artist, artist_id, key, song.clone()));
                }
                None => self.ask_world_artist(key, song.clone(), None),
            }
        }

        let credits = subject.credits_key().filter(|k| !self.track_info.contains_key(k));
        if let (Some(key), Some(service)) = (credits, Service::of_uri(&song.uri).filter(|s| self.caps.info(*s))) {
            if self.track_info.len() > 200 {
                self.track_info.clear();
            }
            self.track_info.insert(key.clone(), None);
            self.info_wanted.push_back((service, Kind::Track, key.clone(), key, song));
        }
    }

    /// Asks MusicBrainz about an album.
    fn ask_world_album(&mut self, key: String, song: Song) {
        self.info_asking.insert(format!("album\t{key}"), "MusicBrainz");
        let events = self.events.clone();
        tokio::task::spawn_blocking(move || {
            let result = crate::meta::album(song.main_artist(), &song.album, song.tag("MUSICBRAINZ_ALBUMID"));
            let _ = events.send(Event::AlbumInfo(key, result));
        });
    }

    /// Asks MusicBrainz and Wikipedia about an artist.  `known`: what
    /// Tidal or Qobuz says, if it has no biography.
    fn ask_world_artist(&mut self, key: String, song: Song, known: Option<ArtistInfo>) {
        self.info_asking.insert(format!("artist\t{key}"), "MusicBrainz and Wikipedia");
        let (events, lang) = (self.events.clone(), self.lang.clone());
        tokio::task::spawn_blocking(move || {
            let mbid = song.tag("MUSICBRAINZ_ALBUMARTISTID").or_else(|| song.tag("MUSICBRAINZ_ARTISTID"));
            let result = match (crate::meta::artist(song.main_artist(), mbid, &lang), known) {
                (Ok(Some(mut found)), Some(known)) => {
                    found.facts.extend(known.facts);
                    found.similar = known.similar;
                    Ok(Some(found))
                }
                (Ok(None) | Err(_), Some(known)) if !known.facts.is_empty() || !known.similar.is_empty() => Ok(Some(known)),
                (result, _) => result,
            };
            let _ = events.send(Event::ArtistInfo(key, result));
        });
    }

    fn wanted(&self, node: &Node) -> bool {
        self.paths.iter().any(|p| p.contains(node)) || self.preview_node().as_ref() == Some(node)
    }

    /// These listings may have changed.  Those on the screen stay
    /// there until the new ones arrive.
    fn invalidate(&mut self, which: impl Fn(&Node) -> bool) {
        let keys: Vec<Node> = self.cache.keys().filter(|n| which(n)).cloned().collect();
        for node in keys {
            if self.wanted(&node) {
                self.stale.insert(node);
            } else {
                self.cache.remove(&node);
                self.shown.remove(&node);
            }
        }
    }

    fn ctl(&self, request: Ctl) {
        let _ = self.ctl.send(request);
    }

    /// What plays, as the desktop is told; nothing where MPD is gone.
    fn playing_now(&self) -> crate::mpris::Now {
        crate::mpris::Now::of(self.status.as_ref().filter(|_| self.online), self.current.as_ref())
    }

    /// Tells the desktop what plays, and gives it the cover once that
    /// is there.
    fn tell_desktop(&mut self) {
        let Some(desktop) = &self.desktop else {
            return;
        };
        let now = self.playing_now();
        let cover = now.track.as_ref().map(|t| t.cover.clone());
        desktop.tell(now);
        if let Some(key) = cover.filter(|key| self.desktop_cover.as_ref() != Some(key)) {
            if let Some(Some(image)) = self.covers.get(&key) {
                desktop.cover(&key, image.clone());
                self.desktop_cover = Some(key);
            }
        }
    }

    fn run(&self, commands: Vec<String>, done: Option<String>) {
        self.ctl(Ctl::Run { commands, done });
    }

    fn run1(&self, command: impl Into<String>) {
        self.run(vec![command.into()], None);
    }

    pub fn say(&mut self, text: impl Into<String>, error: bool) {
        let seconds = if error { 6 } else { 3 };
        self.toast = Some(Toast { text: text.into(), error, until: Instant::now() + Duration::from_secs(seconds) });
        self.dirty = true;
    }

    /// Applies the filter of this list again.
    fn refilter(&mut self, node: &Node) {
        let Some(text) = self.filters.get(node) else {
            self.shown.remove(node);
            return;
        };
        let words: Vec<String> = text.to_lowercase().split_whitespace().map(str::to_owned).collect();
        if let Some(all) = self.all_entries(node) {
            let left: Vec<Entry> = all.iter().filter(|e| e.matches(&words)).cloned().collect();
            self.shown.insert(node.clone(), Arc::new(left));
        }
    }

    // ---- events from the workers -----------------------------------------

    pub fn on_event(&mut self, event: Event) {
        self.dirty = true;

        match event {
            Event::Listing { worker, node, result } => {
                if let Some(i) = worker {
                    self.workers[i].busy = false;
                }
                self.inflight.remove(&node);
                self.probing.remove(&node);

                match result {
                    Ok(entries) => {
                        self.find_services(&node, &entries);
                        self.cache.insert(node.clone(), Ok(Arc::new(entries)));
                        self.refilter(&node);
                    }
                    Err(message) => {
                        // what has gone (e.g. a favorite which is none
                        // any more, or a deleted playlist) is no error
                        let gone = message.contains("No such directory") || message.contains("No such playlist");
                        if matches!(self.cache.get(&node), Some(Ok(_))) && !gone {
                            // keep showing the old one
                            self.say(message, true);
                        } else {
                            self.cache.insert(node, Err(message));
                        }
                    }
                }

                self.trim_cache();
            }

            Event::Cover { worker, key, image } => {
                self.workers[worker].busy = false;
                self.cover_inflight.remove(&key);
                self.cover_order.push_back(key.clone());
                self.covers.insert(key, image);
                while self.cover_order.len() > MAX_COVERS {
                    if let Some(old) = self.cover_order.pop_front() {
                        self.covers.remove(&old);
                    }
                }
                self.tell_desktop();
            }

            Event::Resolved { worker, service, uri, label, page, result } => {
                self.workers[worker].busy = false;
                match result {
                    // in a playlist, "F" is about the album of the song
                    Ok((kind, _)) if page && kind == "playlist" => self.favorite_album_of_song(),
                    Ok((kind, id)) => {
                        self.resolved.insert(uri, (kind.clone(), id.clone()));
                        self.toggle_favorite(service, &kind, &id, &label);
                    }
                    // not an album, artist or mix, or an older MPD:
                    // what "F" did before there were mixes
                    Err(_) if page => self.favorite_album_of_song(),
                    Err(message) if message.contains("unknown command") => {
                        self.say(format!("This MPD does not tell what this directory is in {}", service.name()), true);
                    }
                    Err(message) if message.contains("Not an album") => self.say(only_these(service), true),
                    Err(message) => self.say(message, true),
                }
            }

            Event::Picture { worker, result } => {
                self.workers[worker].busy = false;
                match result.and_then(|path| crate::open::show(&path)) {
                    Ok(()) => self.say("Opened the cover", false),
                    Err(message) => self.say(message, true),
                }
            }

            Event::Favorites { worker, lists } => {
                self.workers[worker].busy = false;
                self.favorite_set.clear();
                for (service, list) in lists {
                    self.favorite_set.extend(list.uris.iter().flatten().cloned());
                    // what was known before is better than nothing
                    if !self.shelves[service as usize].take(list) {
                        self.favorites_retry = Some(Instant::now() + Duration::from_secs(5));
                    }
                }
            }

            Event::Server { worker, server } => {
                self.workers[worker].busy = false;
                if server.is_some() {
                    self.server = server;
                }
            }

            Event::History { worker, from, result } => {
                self.workers[worker].busy = false;
                self.stats.loading = false;
                match result {
                    // an answer to a question from before MPD was away is of no use
                    Ok(_) if from != self.stats.plays.len() => self.stats.wanted = true,
                    Ok(plays) => {
                        self.stats.error = None;
                        // a full piece: there may be more
                        self.stats.complete = plays.len() < crate::worker::HISTORY_PAGE;
                        self.stats.wanted = !self.stats.complete;
                        self.stats.plays.extend(plays);
                    }
                    Err(message) => self.stats.error = Some(message),
                }
            }

            Event::Library { worker, result } => {
                self.workers[worker].busy = false;
                match result {
                    Ok(library) => {
                        self.stats.library = Some(library);
                        self.stats.library_error = None;
                    }
                    Err(message) => self.stats.library_error = Some(message),
                }
            }

            Event::Status(status, song) => {
                self.status = Some(status);
                self.current = song;
                self.last_sync = Instant::now();
                if self.follow_playing {
                    self.select_playing();
                }
                self.tell_desktop();
            }

            Event::Desktop(command) => {
                if command == crate::mpris::Command::Quit {
                    self.quit = true;
                }
                let commands = command.commands(&self.playing_now());
                if !commands.is_empty() && self.online {
                    self.run(commands, None);
                }
            }

            Event::Done(text) => self.say(text, false),
            Event::Failed(text) => {
                self.say(text, true);
                // a favorite may not have become one
                self.favorites_wanted = true;
            }

            Event::Changed(subsystems) => {
                for s in &subsystems {
                    match s.as_str() {
                        "database" => {
                            self.invalidate(|n| !matches!(n, Node::Queue | Node::Searches | Node::Playlists | Node::Playlist(_)));
                            self.server_wanted = true;
                            self.stats.library_wanted = true;
                            // the favorite albums and artists of Tidal are part of it
                            self.favorites_wanted = true;
                        }
                        "stored_playlist" => {
                            // also where the services show their playlists
                            let dirs: Vec<String> = Service::ALL
                                .into_iter()
                                .filter_map(|s| Some(format!("{}Playlists", self.caps.prefix(s)?)))
                                .collect();
                            self.invalidate(|n| match n {
                                Node::Playlists | Node::Playlist(_) => true,
                                Node::Dir(path) => dirs.iter().any(|d| path.starts_with(d.as_str())),
                                _ => false,
                            });
                            self.favorites_wanted = true;
                        }
                        "playlist" => self.ctl(Ctl::Queue),
                        "output" | "options" => self.server_wanted = true,
                        "player" => {
                            self.resync = Some(Instant::now() + Duration::from_millis(1200));
                            // a song may have ended: it is in the history now
                            self.stats.wanted = true;
                        }
                        _ => {}
                    }
                }
                self.ctl(Ctl::Status);
            }

            Event::Link(Ok(linked)) => {
                self.online = true;
                self.caps.ids = linked.ids;
                self.caps.qobuz_ids = linked.qobuz_ids;
                self.caps.tidal_info = linked.tidal_info;
                self.caps.qobuz_info = linked.qobuz_info;
                self.caps.history = linked.history;
                self.stats.reset();
                if self.configured != linked.services {
                    // another MPD than before, or another configuration:
                    // its libraries are looked for again
                    self.configured = linked.services;
                    self.caps.tidal = None;
                    self.caps.qobuz = None;
                    self.probes.clear();
                    for service in Service::ALL {
                        self.paths[Tab::of(service).index()].clear();
                    }
                    if !self.tabs().contains(&self.tab) {
                        self.tab = Tab::Queue;
                    }
                }
                self.link_error.clear();
                // whatever failed while MPD was away deserves another try
                self.cache.retain(|_, v| v.is_ok());
                self.invalidate(|n| !matches!(n, Node::Searches));
                self.favorites_wanted = true;
                self.server_wanted = true;
                self.ctl(Ctl::Status);
                self.ctl(Ctl::Queue);
            }

            Event::Link(Err(message)) => {
                self.online = false;
                self.link_error = message;
                // their answers will never come
                self.inflight.clear();
                self.cover_inflight.clear();
                for worker in &mut self.workers {
                    worker.busy = false;
                }
                self.tell_desktop();
            }

            Event::Proto(key, proto) => {
                self.protos.insert(key, proto);
            }

            Event::Lyrics(uri, result) => {
                self.lyrics.insert(uri, Some(result.map(|found| found.map(Arc::new))));
            }
            Event::ServiceInfo { worker, service, kind, key, song, result } => {
                self.workers[worker].busy = false;
                match kind {
                    Kind::Album => match result {
                        Ok(pairs) => {
                            self.info_done(format!("album\t{key}"), false);
                            self.album_info.insert(key, Some(Ok(Some(Arc::new(crate::streaming::album(service, &pairs))))));
                        }
                        // the service can not be reached, or MPD has
                        // lost it: somebody else may know the album
                        Err(_) => self.ask_world_album(key, *song),
                    },
                    Kind::Artist => match result.ok().map(|pairs| crate::streaming::artist(service, &pairs)) {
                        Some(found) if !found.bio.is_empty() => {
                            self.info_done(format!("artist\t{key}"), false);
                            self.artist_info.insert(key, Some(Ok(Some(Arc::new(found)))));
                        }
                        // they have no biography of many artists
                        found => self.ask_world_artist(key, *song, found),
                    },
                    Kind::Track => {
                        let credits = result.ok().map(|pairs| crate::streaming::credits(&pairs)).filter(|c| !c.is_empty());
                        self.track_info.insert(key, Some(Ok(credits.map(Arc::new))));
                    }
                    Kind::Lyrics => match result.ok().and_then(|pairs| crate::lyrics::from_mpd(&pairs)) {
                        Some(found) => {
                            self.lyrics.insert(key, Some(Ok(Some(Arc::new(found)))));
                        }
                        // Tidal has none: somebody else may have them
                        None => self.ask_world_lyrics(*song),
                    },
                }
            }
            Event::AlbumInfo(key, result) => {
                self.info_done(format!("album\t{key}"), result.is_err());
                self.album_info.insert(key, Some(result.map(|found| found.map(Arc::new))));
            }
            Event::ArtistInfo(key, result) => {
                self.info_done(format!("artist\t{key}"), result.is_err());
                self.artist_info.insert(key, Some(result.map(|found| found.map(Arc::new))));
            }
        }
    }

    /// Finds out where the Tidal plugin is: it is the directory which
    /// contains these.
    fn find_services(&mut self, node: &Node, entries: &[Entry]) {
        let missing = self.missing();
        if missing.is_empty() {
            return;
        }

        let has = |name: &str| entries.iter().any(|e| matches!(e, Entry::Node { node: Node::Dir(_), label, .. } if label == name));
        let found = missing.iter().copied().find(|s| s.marks().into_iter().all(has));

        let (service, prefix, root) = match (node, found) {
            (Node::Root, Some(service)) => (service, String::new(), Node::Root),
            (Node::Root, None) => {
                self.probes = entries
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Node { node: node @ Node::Dir(_), .. } => Some(node.clone()),
                        _ => None,
                    })
                    .collect();
                return;
            }
            (Node::Dir(path), Some(service)) if !path.contains('/') => (service, format!("{path}/"), node.clone()),
            _ => return,
        };

        match service {
            Service::Tidal => self.caps.tidal = Some(prefix),
            Service::Qobuz => self.caps.qobuz = Some(prefix),
        }
        if self.missing().is_empty() {
            self.probes.clear();
        }
        self.labels.insert(root.clone(), service.name().to_owned());
        self.paths[Tab::of(service).index()] = vec![root];
        // artists get more from Tidal now, and what was listed before
        // MPD could be asked for one place only may have been of both
        self.invalidate(|n| matches!(n, Node::Artist { .. } | Node::Album { .. } | Node::Search(_)));
    }

    fn trim_cache(&mut self) {
        if self.cache.len() > MAX_LISTINGS {
            let keep: HashSet<Node> = self.paths.iter().flatten().cloned().chain(self.preview_node()).collect();
            self.cache.retain(|n, _| keep.contains(n) || matches!(n, Node::Queue | Node::Searches | Node::Playlists));
            let cache = &self.cache;
            self.shown.retain(|n, _| cache.contains_key(n));
            self.filters.retain(|n, _| cache.contains_key(n));
        }
    }

    pub fn on_tick(&mut self) {
        self.ticks += 1;

        if self.toast.as_ref().is_some_and(|t| Instant::now() >= t.until) {
            self.toast = None;
            self.dirty = true;
        }

        let waiting = |key: Option<String>, loaded: bool| key.is_some() && !loaded;
        let info = self.tab == Tab::Info
            && self.subject().is_some_and(|s| {
                waiting(s.album_key(), s.album_key().is_some_and(|k| matches!(self.album_info.get(&k), Some(Some(_)))))
                    || waiting(s.artist_key(), s.artist_key().is_some_and(|k| matches!(self.artist_info.get(&k), Some(Some(_)))))
            });
        let busy = !self.inflight.is_empty() || !self.cover_inflight.is_empty() || info;
        let playing = self.status.as_ref().is_some_and(|s| s.state == PlayState::Play);
        let lyrics = playing && self.tab == Tab::Lyrics;
        if ((busy || lyrics) && self.ticks % 4 == 0) || (playing && self.ticks % 10 == 0) {
            self.dirty = true;
        }

        // so does a cover which moves, where it is shown
        if self.moving.on() && matches!(self.tab, Tab::Queue | Tab::Lyrics) && (playing || self.moving.waiting()) {
            self.dirty = true;
        }

        // needles want to move smoothly, and to fall back after the music
        if self.meter_visible() {
            if let Some(meter) = &mut self.meter {
                if meter.poll() && (playing || meter.moving() || self.art.waiting()) {
                    self.dirty = true;
                }
            }
        }

        if self.resync.is_some_and(|at| Instant::now() >= at) {
            self.resync = None;
            self.ctl(Ctl::Status);
        }

        // the clock of this computer is not the one of the DAC
        if playing && self.online && self.last_sync.elapsed() > Duration::from_secs(20) {
            self.last_sync = Instant::now();
            self.ctl(Ctl::Status);
        }
    }

    // ---- keys ------------------------------------------------------------

    pub fn on_term(&mut self, event: TermEvent) {
        match event {
            TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                self.dirty = true;
                self.on_key(key);
            }
            TermEvent::Resize(..) => self.dirty = true,
            _ => {}
        }
    }

    fn on_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }

        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.on_normal_key(key),
            Mode::Help => {}
            Mode::Input { kind, mut text } => match key.code {
                KeyCode::Enter => self.on_input(kind, text.trim()),
                KeyCode::Esc => {
                    if matches!(kind, Input::Filter) {
                        self.set_filter(None);
                    }
                }
                KeyCode::Backspace | KeyCode::Char(_) => {
                    match key.code {
                        KeyCode::Char('u') if ctrl => text.clear(),
                        KeyCode::Char(c) if !ctrl => text.push(c),
                        KeyCode::Backspace => {
                            text.pop();
                        }
                        _ => {}
                    }
                    if matches!(kind, Input::Filter) {
                        // narrow the list while typing
                        self.set_filter(Some(text.clone()));
                    }
                    self.mode = Mode::Input { kind, text };
                }
                _ => self.mode = Mode::Input { kind, text },
            },
            Mode::Form { mut query, field } => {
                // after the fields comes the scope, which is not typed
                let last = Query::FIELDS.len();
                let scopes = self.scopes();
                match key.code {
                    KeyCode::Enter => self.search(query),
                    KeyCode::Esc => {}
                    KeyCode::Down | KeyCode::Tab => self.mode = Mode::Form { query, field: if field == last { 0 } else { field + 1 } },
                    KeyCode::Up | KeyCode::BackTab => self.mode = Mode::Form { query, field: if field == 0 { last } else { field - 1 } },
                    _ if field == last => {
                        match key.code {
                            KeyCode::Right | KeyCode::Char(' ') => query.scope = turn(&scopes, query.scope, false),
                            KeyCode::Left => query.scope = turn(&scopes, query.scope, true),
                            _ => {}
                        }
                        self.mode = Mode::Form { query, field };
                    }
                    _ => {
                        match key.code {
                            KeyCode::Char('u') if ctrl => query.field_mut(field).clear(),
                            KeyCode::Char(c) if !ctrl => query.field_mut(field).push(c),
                            KeyCode::Backspace => {
                                query.field_mut(field).pop();
                            }
                            _ => {}
                        }
                        self.mode = Mode::Form { query, field };
                    }
                }
            }
            Mode::Confirm(what) => {
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter) {
                    match what {
                        Confirm::ClearQueue => self.run(vec!["clear".into()], Some("Queue cleared".into())),
                        Confirm::RemoveFromPlaylist { name, index, title } => self.run(
                            vec![format!("playlistdelete {} {index}", quote(&name))],
                            Some(format!("Removed “{title}” from {name}")),
                        ),
                        Confirm::DeletePlaylist(name) => {
                            let mut commands = vec![format!("rm {}", quote(&name))];
                            // MPD deletes a playlist of a streaming
                            // service only when it is empty
                            if Service::ALL.into_iter().any(|s| name.starts_with(s.playlist_prefix())) {
                                commands.insert(0, format!("playlistclear {}", quote(&name)));
                            }
                            self.run(commands, Some(format!("Deleted the playlist {name}")))
                        }
                    }
                }
            }
            Mode::Pick { uris, sel } => self.on_pick_key(key, uris, sel),
        }
    }

    fn on_input(&mut self, kind: Input, text: &str) {
        match kind {
            Input::Search => self.search(Query::words(text)),
            Input::Filter => {
                if text.is_empty() {
                    self.set_filter(None);
                }
            }
            _ if text.is_empty() => {}
            Input::SaveQueue => self.run(vec![format!("save {}", quote(text))], Some(format!("Saved the queue as {text}"))),
            Input::Rename(old) => {
                if old != text {
                    self.run(vec![format!("rename {} {}", quote(&old), quote(text))], Some(format!("Renamed to {text}")));
                }
            }
            Input::NewPlaylist(uris) => {
                let commands = uris.iter().map(|u| format!("playlistadd {} {}", quote(text), quote(u))).collect();
                self.run(commands, Some(format!("Added to the new playlist {text}")));
            }
        }
    }

    fn on_pick_key(&mut self, key: KeyEvent, uris: Vec<String>, sel: usize) {
        let names: Vec<String> = self
            .all_entries(&Node::Playlists)
            .iter()
            .flat_map(|e| e.iter())
            .filter_map(|e| match e {
                Entry::Node { node: Node::Playlist(name), .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        // after the playlists comes "a new one"
        let last = names.len();

        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {}
            KeyCode::Down | KeyCode::Char('j') => self.mode = Mode::Pick { uris, sel: (sel + 1).min(last) },
            KeyCode::Up | KeyCode::Char('k') => self.mode = Mode::Pick { uris, sel: sel.saturating_sub(1) },
            KeyCode::Enter => match names.get(sel) {
                Some(name) => {
                    let commands = uris.iter().map(|u| format!("playlistadd {} {}", quote(name), quote(u))).collect();
                    self.run(commands, Some(format!("Added to {name}")));
                }
                None => {
                    // a new playlist in the service of these songs,
                    // if MPD keeps its playlists
                    let service = Service::ALL.into_iter().find(|s| uris.iter().all(|u| u.starts_with(s.scheme())));
                    let text = match service {
                        Some(s) if self.shelf(s).tracks.is_some() => s.playlist_prefix().to_owned(),
                        _ => String::new(),
                    };
                    self.mode = Mode::Input { kind: Input::NewPlaylist(uris), text };
                }
            },
            _ => self.mode = Mode::Pick { uris, sel },
        }
    }

    fn on_normal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);

        // what works everywhere
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char(c @ '0'..='9') => {
                if let Some(tab) = self.tabs().into_iter().find(|t| self.tab_key(*t) == Some(c)) {
                    self.go(tab);
                }
            }
            KeyCode::Tab => self.go(self.neighbor(false)),
            KeyCode::BackTab => self.go(self.neighbor(true)),
            KeyCode::Char('f') if ctrl => {
                let query = match self.path().last() {
                    Some(Node::Search(query)) if self.tab == Tab::Search => query.clone(),
                    _ => Query::default(),
                };
                self.go(Tab::Search);
                self.mode = Mode::Form { query, field: 0 };
            }
            KeyCode::Char('/') => self.mode = Mode::Input { kind: Input::Search, text: String::new() },
            KeyCode::Char('L') => self.toggle_tab(Tab::Lyrics),
            KeyCode::Char('T') => self.toggle_tab(Tab::Stats),
            KeyCode::Char('i') => {
                let chosen = self.selected().and_then(|e| e.song().cloned()).filter(|_| self.tab != Tab::Info);
                match chosen {
                    Some(song) => {
                        self.pinned = Some(song).filter(|s| self.current.as_ref().is_none_or(|c| c.uri != s.uri));
                        self.info_scroll = 0;
                        self.go(Tab::Info);
                    }
                    None => self.toggle_tab(Tab::Info),
                }
            }

            // playback
            KeyCode::Char(' ') => {
                let stopped = self.status.as_ref().is_none_or(|s| s.state == PlayState::Stop);
                self.run1(if stopped { "play" } else { "pause" });
            }
            KeyCode::Char('n') | KeyCode::Char('>') => self.run1("next"),
            KeyCode::Char('b') | KeyCode::Char('<') => self.run1("previous"),
            KeyCode::Char('s') => self.run1("stop"),
            KeyCode::Char('.') => self.run1("seekcur +10"),
            KeyCode::Char(',') => self.run1("seekcur -10"),
            KeyCode::Char('+') | KeyCode::Char('=') => self.volume(5),
            KeyCode::Char('-') => self.volume(-5),
            KeyCode::Char('z') => self.toggle("random", |s| s.random),
            KeyCode::Char('x') => self.toggle("repeat", |s| s.repeat),
            KeyCode::Char('c') => self.toggle("consume", |s| s.consume),
            KeyCode::Char('y') => self.toggle("single", |s| s.single),
            KeyCode::Char('D') => {
                if self.status.as_ref().is_some_and(|s| s.queue_len > 0) {
                    self.mode = Mode::Confirm(Confirm::ClearQueue);
                }
            }
            KeyCode::Char('Z') => self.run(vec!["shuffle".into()], Some("Queue shuffled".into())),
            KeyCode::Char('S') => {
                if self.status.as_ref().is_some_and(|s| s.queue_len > 0) {
                    self.mode = Mode::Input { kind: Input::SaveQueue, text: String::new() };
                } else {
                    self.say("The queue is empty", true);
                }
            }

            KeyCode::Char('v') => self.next_meter(true),
            KeyCode::Char('V') => self.next_meter(false),
            KeyCode::Char('M') => self.toggle_meter_art(),
            KeyCode::Char('X') => self.next_move(true),
            KeyCode::Char('W') => self.next_move(false),
            KeyCode::Char('P') => self.next_theme(true),
            KeyCode::Char('O') => self.next_theme(false),
            KeyCode::Char('u') if !ctrl => self.update(),
            KeyCode::Char('R') => self.reload(),

            // about a song, wherever it is shown
            KeyCode::Char('r') => self.radio(),
            KeyCode::Char('A') => self.album(),
            KeyCode::Char('e') => self.artist(),
            KeyCode::Char('f') => self.favorite(),
            KeyCode::Char('F') => self.favorite_page(),
            KeyCode::Char('m') => self.cycle_scope(),
            KeyCode::Char('p') => self.pick_playlist(),

            _ => match self.tab {
                Tab::Info => self.on_info_key(key),
                Tab::Server => self.on_server_key(key),
                Tab::Stats => self.on_stats_key(key),
                Tab::Lyrics => {}
                _ => self.on_list_key(key),
            },
        }
    }

    fn on_info_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.info_scroll = self.info_scroll.saturating_add(1),
            KeyCode::Up | KeyCode::Char('k') => self.info_scroll = self.info_scroll.saturating_sub(1),
            KeyCode::PageDown => self.info_scroll = self.info_scroll.saturating_add(10),
            KeyCode::PageUp => self.info_scroll = self.info_scroll.saturating_sub(10),
            KeyCode::Home | KeyCode::Char('g') => self.info_scroll = 0,
            KeyCode::Esc => {
                // back to the song which is playing
                self.pinned = None;
                self.info_scroll = 0;
            }
            KeyCode::Char('E') => self.open_label(),
            KeyCode::Char('B') => self.open_booklet(),
            KeyCode::Char('C') => self.open_cover(),
            _ => {}
        }
    }

    /// What is known about the album which Info is about.
    fn subject_album(&mut self) -> Option<Arc<AlbumInfo>> {
        let found = self.subject().and_then(|s| s.album_key()).map(|key| self.album_info(&key));
        match found {
            Some(Found::Ready(info)) => Some(info),
            Some(Found::Loading) => {
                self.say("Still asking about this album; try again in a moment", true);
                None
            }
            _ => {
                self.say("Nothing is known about this album", true);
                None
            }
        }
    }

    /// Shows the albums of the label of this album.
    fn open_label(&mut self) {
        let Some(info) = self.subject_album() else {
            return;
        };
        match (&info.label, self.caps.prefix(Service::Qobuz)) {
            (Some((name, id)), Some(prefix)) => {
                let node = Node::Dir(format!("{prefix}Label/{id}"));
                self.open(node, format!("Label: {name}"));
            }
            (None, _) if self.subject().is_some_and(|s| Service::of_uri(&s.song.uri) != Some(Service::Qobuz)) => {
                self.say("Only Qobuz shows the albums of a label", true)
            }
            _ => self.say("This MPD does not tell which label of Qobuz this is", true),
        }
    }

    /// Shows the booklet of this album with the program which the
    /// desktop has for it.
    fn open_booklet(&mut self) {
        let Some(info) = self.subject_album() else {
            return;
        };
        match info.booklets.first().map(|url| crate::open::show(url)) {
            Some(Ok(())) => self.say("Opened the booklet", false),
            Some(Err(message)) => self.say(message, true),
            None => self.say("This album has no booklet", true),
        }
    }

    /// Shows the cover of this song in its full size, in the same way.
    fn open_cover(&mut self) {
        if let Some(song) = self.subject().map(|s| s.song) {
            let name = if song.album.is_empty() { song.title().to_owned() } else { format!("{} – {}", song.main_artist(), song.album) };
            self.picture_wanted = Some((song.uri, name));
        }
    }

    fn on_stats_key(&mut self, key: KeyEvent) {
        let stats = &mut self.stats;
        match key.code {
            KeyCode::Left | KeyCode::Char('h') => (stats.page, stats.scroll) = (stats.page.step(true), 0),
            KeyCode::Right | KeyCode::Char('l') => (stats.page, stats.scroll) = (stats.page.step(false), 0),
            KeyCode::Char('[') => (stats.period, stats.scroll) = (stats.period.step(true), 0),
            KeyCode::Char(']') => (stats.period, stats.scroll) = (stats.period.step(false), 0),
            // the rankings end where they end: see `charts::ranking`
            KeyCode::Down | KeyCode::Char('j') => stats.scroll = (stats.scroll + 1).min(60),
            KeyCode::Up | KeyCode::Char('k') => stats.scroll = stats.scroll.saturating_sub(1),
            KeyCode::Home | KeyCode::Char('g') => stats.scroll = 0,
            _ => {}
        }
    }

    fn on_server_key(&mut self, key: KeyEvent) {
        let rows = self.server_rows();
        let last = rows.len().saturating_sub(1);
        self.server_sel = self.server_sel.min(last);
        let row = rows.get(self.server_sel).cloned();
        let step: i32 = match key.code {
            KeyCode::Left | KeyCode::Char('h') => -1,
            _ => 1,
        };

        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.server_sel = (self.server_sel + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => self.server_sel = self.server_sel.saturating_sub(1),
            KeyCode::Enter | KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l') => match row {
                Some(ServerRow::Output(id)) => self.run1(format!("toggleoutput {id}")),
                Some(ServerRow::ReplayGain) => {
                    const MODES: [&str; 4] = ["off", "track", "album", "auto"];
                    let now = self.server.as_ref().map_or("off", |s| s.replay_gain.as_str());
                    let index = MODES.iter().position(|m| *m == now).unwrap_or(0) as i32;
                    let next = MODES[(index + step).rem_euclid(MODES.len() as i32) as usize];
                    self.run1(format!("replay_gain_mode {next}"));
                }
                Some(ServerRow::Crossfade) => {
                    let now = self.status.as_ref().map_or(0, |s| s.crossfade) as i32;
                    self.run1(format!("crossfade {}", (now + step).clamp(0, 30)));
                }
                Some(ServerRow::Update) if key.code == KeyCode::Enter => self.update(),
                _ => {}
            },
            _ => {}
        }
    }

    fn on_list_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let page = 10;

        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::Char('d') if ctrl => self.move_by(page),
            KeyCode::Char('u') if ctrl => self.move_by(-page),
            KeyCode::Home | KeyCode::Char('g') => self.move_to(0, 1),
            KeyCode::End | KeyCode::Char('G') => self.move_to(usize::MAX, -1),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => self.leave(),
            KeyCode::Right | KeyCode::Char('l') => self.enter(false),
            KeyCode::Enter => self.enter(true),
            KeyCode::Esc => {
                if self.node().is_some_and(|n| self.filters.contains_key(n)) {
                    self.set_filter(None);
                } else {
                    self.leave();
                }
            }
            KeyCode::Char('t') => {
                if let Some(node) = self.node() {
                    let text = self.filters.get(node).cloned().unwrap_or_default();
                    self.mode = Mode::Input { kind: Input::Filter, text };
                }
            }

            KeyCode::Char('a') => self.add(false),
            KeyCode::Char('w') => self.add(true),
            KeyCode::Char('o') => self.play_from_here(),
            KeyCode::Char('d') | KeyCode::Delete => self.delete(),
            KeyCode::Char('J') => self.shift(1),
            KeyCode::Char('K') => self.shift(-1),
            KeyCode::Char('N') => {
                if let Some(Entry::Node { node: Node::Playlist(name), .. }) = self.selected() {
                    self.mode = Mode::Input { kind: Input::Rename(name.clone()), text: name };
                }
            }
            _ => {}
        }
    }

    // ---- moving ------------------------------------------------------------

    fn go(&mut self, tab: Tab) {
        if tab == self.tab {
            // again: back to the top of this tab
            let path = &mut self.paths[tab.index()];
            if path.len() > 1 {
                path.truncate(1);
            }
            if tab == Tab::Queue {
                self.select_playing();
            }
        } else {
            if !matches!(self.tab, Tab::Lyrics | Tab::Info | Tab::Stats) {
                self.last_tab = self.tab;
            }
            self.tab = tab;
            if tab == Tab::Stats {
                // what has been played since it was last looked at
                self.stats.wanted = true;
            }
            if tab == Tab::Queue && self.follow_playing {
                self.select_playing();
            }
        }
        self.moved();
    }

    /// Opens this tab, or goes back to where one was.
    fn toggle_tab(&mut self, tab: Tab) {
        if self.tab == tab {
            let back = self.last_tab;
            self.go(back);
        } else {
            self.go(tab);
        }
    }

    fn moved(&mut self) {
        self.last_move = Instant::now();
        // an error is shown until the cursor leaves; then it may be tried again
        let keep: Vec<Node> = self.path().to_vec();
        self.cache.retain(|n, v| v.is_ok() || keep.contains(n));
    }

    /// `step`: where to go on if this is a header.
    fn move_to(&mut self, index: usize, step: isize) {
        let Some(node) = self.node().cloned() else {
            return;
        };
        let Some(entries) = self.entries(&node).filter(|e| !e.is_empty()) else {
            return;
        };
        if node == Node::Queue {
            self.follow_playing = false;
        }

        let mut index = index.min(entries.len() - 1) as isize;
        while entries[index as usize].is_header() {
            let next = index + step.signum();
            if next < 0 || next as usize >= entries.len() {
                // nothing beyond this header: stay where the cursor was
                index = self.selected_index(&node) as isize;
                break;
            }
            index = next;
        }
        self.sel.insert(node, index as usize);
        self.moved();
    }

    fn move_by(&mut self, delta: isize) {
        let Some(node) = self.node() else {
            return;
        };
        let current = self.selected_index(node) as isize;
        self.move_to((current + delta).max(0) as usize, if delta < 0 { -1 } else { 1 });
    }

    fn leave(&mut self) {
        let path = &mut self.paths[self.tab.index()];
        if path.len() > 1 {
            path.pop();
            self.moved();
        }
    }

    /// Shows this list: on top of the one which is shown, or in the
    /// library if this tab shows no lists to walk through.
    fn open(&mut self, node: Node, label: String) {
        self.labels.insert(node.clone(), label);
        if self.tab.browses() {
            self.paths[self.tab.index()].push(node);
        } else {
            self.last_tab = self.tab;
            self.tab = Tab::Library;
            self.paths[Tab::Library.index()] = vec![Node::Root, node];
        }
        self.moved();
    }

    fn enter(&mut self, play: bool) {
        match self.selected() {
            Some(Entry::Node { node, label, .. }) => {
                if !matches!(node, Node::Playlists | Node::Searches | Node::Search(_)) {
                    self.labels.insert(node.clone(), label);
                }
                self.paths[self.tab.index()].push(node);
                self.moved();
            }
            Some(Entry::Song(song)) if play => match (self.tab, song.id) {
                (Tab::Queue, Some(id)) => self.run1(format!("playid {id}")),
                _ => self.ctl(Ctl::PlayNow(song.uri)),
            },
            _ => {}
        }
    }

    fn select_playing(&mut self) {
        self.follow_playing = true;
        if self.filters.contains_key(&Node::Queue) {
            return;
        }
        if let Some(pos) = self.status.as_ref().and_then(|s| s.song_pos) {
            self.sel.insert(Node::Queue, pos);
        }
    }

    fn set_filter(&mut self, text: Option<String>) {
        let Some(node) = self.node().cloned() else {
            return;
        };
        match text {
            Some(text) => {
                self.filters.insert(node.clone(), text);
            }
            None => {
                self.filters.remove(&node);
            }
        }
        self.refilter(&node);
        self.sel.insert(node, 0);
        self.moved();
    }

    fn search(&mut self, query: Query) {
        if query.is_empty() {
            return;
        }

        let node = Node::Search(query.clone());
        // search again even if this was asked before
        self.cache.remove(&node);
        self.shown.remove(&node);
        self.filters.remove(&node);
        self.sel.remove(&node);

        self.searches.retain(|q| *q != query);
        self.searches.insert(0, query);
        let history = self.searches.iter().map(|q| Entry::node(Node::Search(q.clone()), q.label())).collect();
        self.cache.insert(Node::Searches, Ok(Arc::new(history)));
        self.sel.insert(Node::Searches, 0);

        if self.tab != Tab::Search {
            self.last_tab = self.tab;
            self.tab = Tab::Search;
        }
        self.paths[Tab::Search.index()] = vec![Node::Searches, node];
        self.moved();
    }

    // ---- actions on the selection ------------------------------------------

    /// The commands which put this entry into the queue, each with
    /// room for a position after it.
    fn add_commands(&self, entry: &Entry) -> Option<(Vec<String>, String)> {
        let songs = |node: &Node| -> Option<Vec<String>> {
            let entries = self.entries(node)?;
            let commands: Vec<String> = entries.iter().filter_map(|e| e.song()).map(|s| format!("add {}", quote(&s.uri))).collect();
            (!commands.is_empty()).then_some(commands)
        };

        Some(match entry {
            Entry::Song(song) => (vec![format!("add {}", quote(&song.uri))], song.title().to_owned()),
            Entry::Header(_) => return None,
            Entry::Node { node, label, .. } => match node {
                Node::Dir(path) => (vec![format!("add {}", quote(path))], label.clone()),
                Node::Playlist(name) => (vec![format!("load {} 0:", quote(name))], label.clone()),
                Node::Album { artist, album, edition } => match songs(node) {
                    // what is shown is what gets added
                    Some(commands) => (commands, label.clone()),
                    None => {
                        let edition = if self.caps.ids { edition } else { &Edition::Any };
                        (vec![format!("{} position", Node::album_command("findadd", artist, album, edition, &self.caps))], label.clone())
                    }
                },
                Node::Search(_) => (songs(node)?, label.clone()),
                _ => return None,
            },
        })
    }

    /// `next`: right after the song which is playing, not at the end.
    fn add(&mut self, next: bool) {
        if self.tab == Tab::Queue {
            return;
        }
        let Some(entry) = self.selected() else {
            return;
        };
        let Some((commands, label)) = self.add_commands(&entry) else {
            self.say("Open this and choose what to add", true);
            return;
        };

        let next = next && self.status.as_ref().is_some_and(|s| s.state != PlayState::Stop && s.song_pos.is_some());
        let commands = commands
            .into_iter()
            .enumerate()
            .map(|(i, c)| match next {
                // after what is playing, in this order
                true => format!("{c} +{i}"),
                false => c.strip_suffix(" position").or(c.strip_suffix(" 0:")).unwrap_or(&c).to_owned(),
            })
            .collect();
        let done = if next { format!("“{label}” plays next") } else { format!("Added “{label}”") };
        self.run(commands, Some(done));
    }

    /// Replaces the queue with this list and starts with the selected
    /// song, like putting on a record.
    fn play_from_here(&mut self) {
        let Some(node) = self.node().cloned() else {
            return;
        };
        let Some(entry) = self.selected() else {
            return;
        };

        if node == Node::Queue {
            if let Some(id) = entry.song().and_then(|s| s.id) {
                self.run1(format!("playid {id}"));
            }
            return;
        }

        let mut commands = vec!["clear".to_owned()];
        match &entry {
            Entry::Song(selected) => {
                let Some(entries) = self.entries(&node) else {
                    return;
                };
                let songs: Vec<&Song> = entries.iter().filter_map(|e| e.song()).collect();
                let index = songs.iter().position(|s| s.uri == selected.uri).unwrap_or(0);
                commands.extend(songs.iter().map(|s| format!("add {}", quote(&s.uri))));
                commands.push(format!("play {index}"));
            }
            _ => {
                let Some((add, _)) = self.add_commands(&entry) else {
                    self.say("Open this and choose what to play", true);
                    return;
                };
                commands.extend(add.into_iter().map(|c| c.strip_suffix(" position").or(c.strip_suffix(" 0:")).unwrap_or(&c).to_owned()));
                commands.push("play".to_owned());
            }
        }
        self.run(commands, None);
    }

    /// The place of the selected song in the list as MPD has it.
    fn real_index(&mut self, node: &Node) -> Option<usize> {
        if self.filters.get(node).is_some_and(|f| !f.is_empty()) {
            self.say("Clear the filter first (esc)", true);
            return None;
        }
        Some(self.selected_index(node))
    }

    fn delete(&mut self) {
        let Some(node) = self.node().cloned() else {
            return;
        };

        match (&node, self.selected()) {
            (Node::Queue, Some(Entry::Song(song))) => {
                if let Some(id) = song.id {
                    self.run1(format!("deleteid {id}"));
                }
            }
            (Node::Playlist(name), Some(Entry::Song(song))) => {
                if let Some(index) = self.real_index(&node) {
                    self.mode = Mode::Confirm(Confirm::RemoveFromPlaylist { name: name.clone(), index, title: song.title().to_owned() });
                }
            }
            (Node::Playlists, Some(Entry::Node { node: Node::Playlist(name), .. })) => {
                self.mode = Mode::Confirm(Confirm::DeletePlaylist(name));
            }
            _ => {}
        }
    }

    /// Moves the selected song up or down.
    fn shift(&mut self, delta: isize) {
        let Some(node) = self.node().cloned() else {
            return;
        };
        if !matches!(node, Node::Queue | Node::Playlist(_)) {
            return;
        }
        let Some(from) = self.real_index(&node) else {
            return;
        };
        let len = self.entries(&node).map_or(0, |e| e.len());
        let to = from as isize + delta;
        if to < 0 || to as usize >= len {
            return;
        }

        match &node {
            Node::Queue => {
                if let Some(id) = self.selected().and_then(|e| e.song().and_then(|s| s.id)) {
                    self.run1(format!("moveid {id} {to}"));
                }
            }
            Node::Playlist(name) => self.run1(format!("playlistmove {} {from} {to}", quote(name))),
            _ => return,
        }
        self.follow_playing = false;
        self.sel.insert(node, to as usize);
    }

    fn song_or_playing(&mut self) -> Option<Song> {
        let song = self.selected_song().or_else(|| self.current.clone());
        if song.is_none() {
            self.say("There is no song here", true);
        }
        song
    }

    fn tidal_song(&mut self) -> Option<Song> {
        let song = self.song_or_playing()?;
        if song.tidal_id().is_none() {
            self.say("This is not a song from Tidal", true);
            return None;
        }
        Some(song)
    }

    fn radio(&mut self) {
        let Some(song) = self.tidal_song() else {
            return;
        };
        let Some(prefix) = self.caps.tidal.clone() else {
            self.say("This MPD has no Tidal library", true);
            return;
        };

        let node = Node::Dir(format!("{prefix}Track Radio/{}", song.tidal_id().unwrap_or_default()));
        self.open(node, format!("Radio: {}", song.title()));
    }

    /// Shows the whole album of the selected song.
    fn album(&mut self) {
        let Some(song) = self.song_or_playing() else {
            return;
        };
        if song.album.is_empty() {
            self.say("This song has no album", true);
            return;
        }
        let node = Node::Album { artist: song.main_artist().to_owned(), album: song.album.clone(), edition: song.edition(self.caps.ids) };
        self.open(node, song.album);
    }

    /// Shows everything of the artist of the selected song (or album).
    fn artist(&mut self) {
        let (name, id) = match self.selected().filter(|_| !matches!(self.tab, Tab::Lyrics | Tab::Info | Tab::Server | Tab::Stats)) {
            // which one in Tidal has this name is found out later
            Some(Entry::Node { node: Node::Album { artist, .. }, .. }) => (artist, String::new()),
            _ => match self.song_or_playing() {
                Some(song) => (song.main_artist().to_owned(), song.main_artist_id().to_owned()),
                None => return,
            },
        };
        if name.is_empty() {
            self.say("The artist of this is unknown", true);
            return;
        }
        self.open(Node::Artist { name: name.clone(), id }, name);
    }

    /// Searches for the same in the next place: everywhere, the
    /// local music, each streaming service.
    fn cycle_scope(&mut self) {
        let query = match self.path().last() {
            Some(Node::Search(query)) if self.tab == Tab::Search => query.clone(),
            _ => {
                self.say("Search for something first (/)", true);
                return;
            }
        };
        let scopes = self.scopes();
        if !self.caps.ids && self.services().is_empty() {
            self.say("This MPD has only local music", true);
            return;
        }
        let scope = turn(&scopes, query.scope, false);
        self.search(Query { scope, ..query });
    }

    /// Makes an album, artist or mix of a service a favorite, or
    /// not.  `kind`: `album`, `artist` or `mix`.
    fn toggle_favorite(&mut self, service: Service, kind: &str, id: &str, label: &str) {
        let shelf = &mut self.shelves[service as usize];
        let supported = shelf.ids && (kind != "mix" || shelf.mix_ids);
        let (set, plural) = match kind {
            "album" => (&mut shelf.albums, "albums"),
            "artist" => (&mut shelf.artists, "artists"),
            "mix" if service == Service::Tidal => (&mut shelf.mixes, "mixes"),
            _ => {
                self.say(only_these(service), true);
                return;
            }
        };
        let Some(set) = set else {
            let name = service.name();
            let why = if supported {
                format!("Your favorite {plural} in {name} are not known yet; try again in a moment")
            } else {
                format!("This MPD can not change your favorite {plural} in {name}")
            };
            self.say(why, true);
            return;
        };

        // shown at once; MPD tells when the favorites have changed
        let add = !set.remove(id);
        if add {
            set.insert(id.to_owned());
        }
        let (action, done) = if add { ("add", "Added") } else { ("delete", "Removed") };
        let to = if add { "to" } else { "from" };
        let command = format!("{}favorite {action} {kind} {id}", service.command());
        self.run(vec![command], Some(format!("{done} the {kind} “{label}” {to} your favorites")));
    }

    /// Makes a directory of a service (an album, artist or mix) a
    /// favorite, or not.  MPD is asked what it is, unless that is
    /// known already.  `page`: it is the list on the screen.
    fn favorite_dir(&mut self, service: Service, path: &str, label: &str, page: bool) {
        match self.resolved.get(path).cloned() {
            Some((kind, id)) => self.toggle_favorite(service, &kind, &id, label),
            None => {
                if !self.resolve_wanted.iter().any(|(_, p, ..)| p == path) {
                    self.resolve_wanted.push_back((service, path.to_owned(), label.to_owned(), page));
                }
            }
        }
    }

    /// The selected song (or the one which is playing), if it is from
    /// a streaming service.
    fn service_song(&mut self) -> Option<(Service, Song)> {
        let song = self.song_or_playing()?;
        match Service::of_uri(&song.uri) {
            Some(service) => Some((service, song)),
            None => {
                self.say("Only what is from Tidal or Qobuz can be a favorite", true);
                None
            }
        }
    }

    /// The album of the selected song becomes a favorite, or not.
    fn favorite_album_of_song(&mut self) {
        let Some((service, song)) = self.service_song() else {
            return;
        };
        let id = match service {
            Service::Tidal => &song.album_id,
            Service::Qobuz => &song.qobuz_album_id,
        };
        if id.is_empty() {
            self.say(format!("MPD does not tell which album of {} this is", service.name()), true);
        } else {
            self.toggle_favorite(service, "album", id, &song.album);
        }
    }

    /// The album or artist which this list is about (or the album of
    /// the selected song) becomes a favorite, or not.
    fn favorite_page(&mut self) {
        let node = self.node().filter(|_| self.tab.browses()).cloned();
        match node {
            Some(Node::Artist { ref name, .. }) => match self.artist_in_service(node.as_ref().unwrap()) {
                Some((service, id)) => self.toggle_favorite(service, "artist", &id, name),
                None => self.say("Neither Tidal nor Qobuz knows this artist", true),
            },
            Some(Node::Album { album, edition: Edition::Tidal(id), .. }) => self.toggle_favorite(Service::Tidal, "album", &id, &album),
            Some(Node::Album { album, edition: Edition::Qobuz(id), .. }) if !id.is_empty() => {
                self.toggle_favorite(Service::Qobuz, "album", &id, &album)
            }
            // an album, artist or mix of a service shown as a directory
            Some(Node::Dir(path)) if self.service_of_dir(&path).is_some_and(|s| self.shelf(s).ids) => {
                let label = path.rsplit('/').next().unwrap_or_default().to_owned();
                let service = self.service_of_dir(&path).unwrap();
                self.favorite_dir(service, &path, &label, true);
            }
            _ => self.favorite_album_of_song(),
        }
    }

    fn favorite(&mut self) {
        // an album or artist in a list
        if self.tab.browses() {
            match self.selected() {
                Some(Entry::Node { node: Node::Album { album, edition, .. }, .. }) => {
                    match edition {
                        Edition::Tidal(id) => self.toggle_favorite(Service::Tidal, "album", &id, &album),
                        Edition::Qobuz(id) if !id.is_empty() => self.toggle_favorite(Service::Qobuz, "album", &id, &album),
                        _ => self.say("Only albums from Tidal or Qobuz can be favorites", true),
                    }
                    return;
                }
                Some(Entry::Node { node: node @ Node::Artist { .. }, label, .. }) => {
                    match self.artist_in_service(&node) {
                        Some((service, id)) => self.toggle_favorite(service, "artist", &id, &label),
                        None => self.say("Open this artist first: there may be more than one with this name", true),
                    }
                    return;
                }
                Some(Entry::Node { node: Node::Dir(path), label, .. }) if self.service_of_dir(&path).is_some() => {
                    let service = self.service_of_dir(&path).unwrap();
                    self.favorite_dir(service, &path, &label, false);
                    return;
                }
                _ => {}
            }
        }

        let Some((service, song)) = self.service_song() else {
            return;
        };
        let Some(favorites) = &self.shelf(service).tracks else {
            self.say(format!("This MPD can not change your favorite songs in {}", service.name()), true);
            return;
        };

        let name = quote(service.favorites());
        let title = song.title().to_owned();
        match favorites.iter().position(|u| *u == song.uri) {
            Some(index) => self.run(
                vec![format!("playlistdelete {name} {index}")],
                Some(format!("Removed “{title}” from your favorites")),
            ),
            None => self.run(
                vec![format!("playlistadd {name} {}", quote(&song.uri))],
                Some(format!("Added “{title}” to your favorites")),
            ),
        }
    }

    fn pick_playlist(&mut self) {
        let uris: Vec<String> = if self.tab.browses() || self.tab == Tab::Queue {
            match self.selected() {
                Some(Entry::Song(song)) => vec![song.uri],
                Some(Entry::Node { node, .. }) if !matches!(node, Node::Root | Node::Playlists | Node::Searches) => self
                    .entries(&node)
                    .iter()
                    .flat_map(|e| e.iter())
                    .filter_map(|e| e.song())
                    .map(|s| s.uri.clone())
                    .collect(),
                _ => Vec::new(),
            }
        } else {
            self.selected_song().iter().map(|s| s.uri.clone()).collect()
        };

        if uris.is_empty() {
            self.say("There are no songs here to add to a playlist", true);
        } else {
            self.mode = Mode::Pick { uris, sel: 0 };
        }
    }

    /// The meters with pixels, or with dots.
    /// The next theme, or the one before.  It lasts until venus
    /// ends: what it starts with is said outside.
    fn next_theme(&mut self, forward: bool) {
        let name = crate::theme::step(forward).name;
        self.say(format!("Theme: {name}   (to start with it: VENUS_THEME={name})"), false);
    }

    /// The next move of the cover of the main screen, or the one
    /// before.  It moves while music plays.
    fn next_move(&mut self, forward: bool) {
        if !self.moving.possible() {
            self.say("This terminal shows no images: the cover stays still", true);
            return;
        }
        self.moving.kind = self.moving.kind.step(forward);
        let name = self.moving.kind.name();
        self.say(format!("Cover: {name}   (to start with it: VENUS_COVER={name})"), false);
    }

    fn toggle_meter_art(&mut self) {
        if !self.art.available() {
            self.say("This terminal shows no images: the meters are drawn with dots", true);
            return;
        }
        self.art.on = !self.art.on;
        self.say(if self.art.on { "Meters drawn with pixels" } else { "Meters drawn with dots" }, false);
    }

    /// The next meter, or the one before; after the last one, none.
    fn next_meter(&mut self, forward: bool) {
        use crate::vu::Kind;

        let Some(meter) = self.meter.as_mut() else {
            self.say("There is no source for a meter; see --vu", true);
            return;
        };

        let kind = match (self.show_vu, forward) {
            (false, true) => Kind::ALL.first().copied(),
            (false, false) => Kind::ALL.last().copied(),
            (true, true) => meter.kind().next(),
            (true, false) => meter.kind().previous(),
        };
        self.show_vu = kind.is_some();
        let Some(kind) = kind else {
            self.say("Meter off", false);
            return;
        };

        meter.set_kind(kind);
        let from = if meter.seen() { String::new() } else { format!(" (nothing comes from {} yet)", meter.source.label()) };
        self.say(format!("Meter: {}{from}", kind.title()), false);
    }

    fn volume(&mut self, delta: i32) {
        if self.status.as_ref().is_some_and(|s| s.volume.is_some()) {
            self.run1(format!("volume {delta:+}"));
        } else {
            self.say("This output has no volume control", true);
        }
    }

    /// Turns a way of playing (e.g. `random`) on or off, and says so:
    /// the word in the corner is easy to miss.
    fn toggle(&mut self, option: &str, get: impl Fn(&Status) -> bool) {
        let Some(on) = self.status.as_ref().map(|s| !get(s)) else {
            return;
        };
        let mut said = option.to_owned();
        if let Some(first) = said.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        said.push_str(if on { " on" } else { " off" });
        self.run(vec![format!("{option} {}", u8::from(on))], Some(said));
    }

    /// Asks MPD to look for changes: new files, or new favorites in Tidal.
    fn update(&mut self) {
        let command = match self.path().get(1).or(self.path().first()) {
            Some(Node::Dir(path)) => {
                let top = path.split('/').next().unwrap_or(path);
                format!("update {}", quote(top))
            }
            _ => "update".to_owned(),
        };
        self.run(vec![command], Some("Updating…".into()));
    }

    fn reload(&mut self) {
        let nodes: Vec<Node> = self.path().iter().cloned().chain(self.preview_node()).collect();
        for node in nodes {
            if matches!(self.cache.get(&node), Some(Err(_))) {
                self.cache.remove(&node);
            } else if self.cache.contains_key(&node) {
                self.stale.insert(node);
            }
        }
        self.covers.retain(|_, image| image.is_some());
        // what was not found (or failed) may be there now
        self.lyrics.retain(|_, v| matches!(v, Some(Ok(Some(_)))));
        self.album_info.retain(|_, v| matches!(v, Some(Ok(Some(_)))));
        self.artist_info.retain(|_, v| matches!(v, Some(Ok(Some(_)))));
        self.track_info.retain(|_, v| matches!(v, Some(Ok(Some(_)))));
        self.info_wanted.clear();
        self.info_retry.clear();
        self.server_wanted = true;
        self.favorites_wanted = true;
        self.ctl(Ctl::Queue);
        self.ctl(Ctl::Status);
    }
}
