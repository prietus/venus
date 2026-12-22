//! The D-Bus side of MPRIS: the two interfaces of the specification
//! (<https://specifications.freedesktop.org/mpris-spec/latest/>) at
//! `/org/mpris/MediaPlayer2`, what they answer, and the signals when
//! something changes.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use image::DynamicImage;
use image::codecs::jpeg::JpegEncoder;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::{Connection, ObjectPath, OwnedVariant, Variant, connection, fdo, interface};

use super::{Command, Loop, Now, Track};
use crate::model::PlayState;
use crate::worker::Event;

const NAME: &str = "org.mpris.MediaPlayer2.venus";
const PATH: &str = "/org/mpris/MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

/// The cover which the desktop is given is no larger than this.
const COVER_PIXELS: u32 = 640;

/// A jump of more than this many seconds in the song is told as a
/// seek; less is the clocks of MPD and of this machine.
const SEEK_SECONDS: f64 = 1.5;

/// What the interfaces answer with.
struct Shared {
    now: Now,
    /// When `now` was made.
    at: Instant,
    /// The cover which is in a file: its name, and the address of the file.
    art: Option<(String, String)>,
    /// That file, to remove it at the end.
    file: Option<PathBuf>,
}

impl Shared {
    /// Microseconds into the song, right now.
    fn position(&self) -> i64 {
        let mut seconds = self.now.position;
        if self.now.state == PlayState::Play {
            seconds += self.at.elapsed().as_secs_f64();
        }
        if let Some(track) = self.now.track.as_ref().filter(|t| t.length > 0.0) {
            seconds = seconds.min(track.length);
        }
        (seconds.max(0.0) * 1e6) as i64
    }

    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        let mut map = HashMap::new();
        let mut put = |key: &str, value: Variant<'_>| {
            if let Ok(value) = OwnedVariant::try_from(value) {
                map.insert(key.to_owned(), value);
            }
        };
        let Some(track) = &self.now.track else {
            put("mpris:trackid", ObjectPath::from_static_str_unchecked(NO_TRACK).into());
            return map;
        };

        if let Ok(path) = ObjectPath::try_from(track_path(track)) {
            put("mpris:trackid", path.into());
        }
        if track.length > 0.0 {
            put("mpris:length", ((track.length * 1e6) as i64).into());
        }
        if let Some((_, url)) = self.art.as_ref().filter(|(key, _)| *key == track.cover) {
            put("mpris:artUrl", url.clone().into());
        }
        put("xesam:title", track.title.clone().into());
        if !track.artists.is_empty() {
            put("xesam:artist", track.artists.clone().into());
        }
        if !track.album.is_empty() {
            put("xesam:album", track.album.clone().into());
        }
        if !track.album_artists.is_empty() {
            put("xesam:albumArtist", track.album_artists.clone().into());
        }
        if let Some(number) = track.number {
            put("xesam:trackNumber", (number as i32).into());
        }
        if let Some(disc) = track.disc {
            put("xesam:discNumber", (disc as i32).into());
        }
        if !track.genres.is_empty() {
            put("xesam:genre", track.genres.clone().into());
        }
        if !track.date.is_empty() {
            put("xesam:contentCreated", track.date.clone().into());
        }
        if !track.url.is_empty() {
            put("xesam:url", track.url.clone().into());
        }
        map
    }
}

/// What a song is called on the bus: by its number in the queue of MPD.
fn track_path(track: &Track) -> String {
    match track.id {
        Some(id) => format!("/venus/track/{id}"),
        None => "/venus/track/unknown".to_owned(),
    }
}

type State = Arc<Mutex<Shared>>;

fn lock(state: &State) -> MutexGuard<'_, Shared> {
    state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// `org.mpris.MediaPlayer2`: the program.
struct Root {
    events: UnboundedSender<Event>,
}

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    /// venus is in a terminal, which it can not bring to the front.
    fn raise(&self) {}

    fn quit(&self) {
        let _ = self.events.send(Event::Desktop(Command::Quit));
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> String {
        "venus".to_owned()
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

/// `org.mpris.MediaPlayer2.Player`: what plays.
struct Player {
    state: State,
    events: UnboundedSender<Event>,
}

impl Player {
    fn ask(&self, command: Command) {
        let _ = self.events.send(Event::Desktop(command));
    }
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.ask(Command::Next);
    }

    fn previous(&self) {
        self.ask(Command::Previous);
    }

    fn pause(&self) {
        self.ask(Command::Pause);
    }

    fn play_pause(&self) {
        self.ask(Command::PlayPause);
    }

    fn stop(&self) {
        self.ask(Command::Stop);
    }

    fn play(&self) {
        self.ask(Command::Play);
    }

    /// Microseconds forward, or backward.
    fn seek(&self, offset: i64) {
        self.ask(Command::Seek(offset as f64 / 1e6));
    }

    /// To this place of this song; nothing if another one plays by now.
    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let current = lock(&self.state).now.track.as_ref().map(track_path);
        if current.as_deref() == Some(track_id.as_str()) {
            self.ask(Command::SetPosition(position as f64 / 1e6));
        }
    }

    fn open_uri(&self, _uri: String) -> fdo::Result<()> {
        Err(fdo::Error::NotSupported("venus opens nothing by its address".to_owned()))
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> String {
        match lock(&self.state).now.state {
            PlayState::Play => "Playing",
            PlayState::Pause => "Paused",
            PlayState::Stop => "Stopped",
        }
        .to_owned()
    }

    #[zbus(property)]
    fn loop_status(&self) -> String {
        lock(&self.state).now.looping.name().to_owned()
    }

    #[zbus(property)]
    fn set_loop_status(&self, value: String) -> zbus::Result<()> {
        match Loop::parse(&value) {
            Some(looping) => {
                self.ask(Command::Loop(looping));
                Ok(())
            }
            None => Err(fdo::Error::InvalidArgs(format!("{value}: None, Track or Playlist")).into()),
        }
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    /// MPD plays at one speed.
    #[zbus(property)]
    fn set_rate(&self, _value: f64) {}

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        lock(&self.state).now.shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&self, value: bool) {
        self.ask(Command::Shuffle(value));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedVariant> {
        lock(&self.state).metadata()
    }

    /// 0 where the output has no volume control: there is no way to
    /// say "unknown".
    #[zbus(property)]
    fn volume(&self) -> f64 {
        lock(&self.state).now.volume.unwrap_or(0.0)
    }

    #[zbus(property)]
    fn set_volume(&self, value: f64) {
        self.ask(Command::Volume(value));
    }

    /// Microseconds; who wants to follow it counts by itself and is
    /// told of jumps with `Seeked`.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        lock(&self.state).position()
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        lock(&self.state).now.queue > 0
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        lock(&self.state).now.queue > 0
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        lock(&self.state).now.queue > 0
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        lock(&self.state).now.track.is_some()
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        lock(&self.state).now.can_seek()
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn can_control(&self) -> bool {
        true
    }
}

enum Update {
    Now(Now),
    Cover(String, Arc<DynamicImage>),
}

/// The way to tell the desktop.
pub struct Handle {
    updates: UnboundedSender<Update>,
    state: State,
}

impl Handle {
    /// This is how it is now.
    pub fn tell(&self, now: Now) {
        let _ = self.updates.send(Update::Now(now));
    }

    /// The cover with this name.
    pub fn cover(&self, key: &str, image: Arc<DynamicImage>) {
        let _ = self.updates.send(Update::Cover(key.to_owned(), image));
    }

    /// At the end: the file of the cover is not left behind.
    pub fn close(&self) {
        if let Some(file) = lock(&self.state).file.take() {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// Makes venus a media player on the session bus.  What the desktop
/// asks for comes as [`Event::Desktop`].  Where there is no bus (a
/// console, a remote shell), nothing happens.
pub fn start(events: UnboundedSender<Event>) -> Option<Handle> {
    // no bus is known: do not let the library look for one in vain
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() && std::env::var_os("XDG_RUNTIME_DIR").is_none() {
        return None;
    }
    let state = Arc::new(Mutex::new(Shared { now: Now::default(), at: Instant::now(), art: None, file: None }));
    let (updates, rx) = unbounded_channel();
    tokio::spawn(serve(state.clone(), rx, events));
    Some(Handle { updates, state })
}

async fn connect(state: &State, events: &UnboundedSender<Event>) -> zbus::Result<Connection> {
    let conn = connection::Builder::session()
        .serve_at(PATH, Root { events: events.clone() })
        .serve_at(PATH, Player { state: state.clone(), events: events.clone() })
        .build()
        .await?;
    // another venus has the name: this one is told apart by its number
    let flags = RequestNameFlags::DO_NOT_QUEUE;
    match conn.request_name_with_flags(NAME, flags).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {}
        _ => {
            let name = format!("{NAME}.instance{}", std::process::id());
            conn.request_name_with_flags(name, flags).await?;
        }
    }
    Ok(conn)
}

async fn serve(state: State, mut updates: UnboundedReceiver<Update>, events: UnboundedSender<Event>) {
    let Ok(Ok(conn)) = tokio::time::timeout(Duration::from_secs(5), connect(&state, &events)).await else {
        // no session bus: the updates are thrown away as they come
        while updates.recv().await.is_some() {}
        return;
    };
    let Ok(player) = conn.object_server().interface::<_, Player>(PATH).await else {
        return;
    };
    let directory = cover_directory();
    if let Some(directory) = &directory {
        sweep(directory);
    }

    while let Some(update) = updates.recv().await {
        match update {
            Update::Now(now) => {
                let (old, expected) = {
                    let mut shared = lock(&state);
                    let expected = shared.position();
                    shared.at = Instant::now();
                    (std::mem::replace(&mut shared.now, now.clone()), expected)
                };
                let (iface, emitter) = (player.get().await, player.signal_emitter());
                // the bus may be gone; then nobody listens anyway
                if old.state != now.state {
                    let _ = iface.playback_status_changed(emitter).await;
                }
                if old.looping != now.looping {
                    let _ = iface.loop_status_changed(emitter).await;
                }
                if old.shuffle != now.shuffle {
                    let _ = iface.shuffle_changed(emitter).await;
                }
                if old.volume != now.volume {
                    let _ = iface.volume_changed(emitter).await;
                }
                if old.track != now.track {
                    let _ = iface.metadata_changed(emitter).await;
                }
                if (old.queue > 0) != (now.queue > 0) {
                    let _ = iface.can_go_next_changed(emitter).await;
                    let _ = iface.can_go_previous_changed(emitter).await;
                    let _ = iface.can_play_changed(emitter).await;
                }
                if old.track.is_some() != now.track.is_some() {
                    let _ = iface.can_pause_changed(emitter).await;
                }
                if old.can_seek() != now.can_seek() {
                    let _ = iface.can_seek_changed(emitter).await;
                }
                // the same song at another place than the clock says
                let same = old.track.is_some() && old.track.as_ref().map(track_path) == now.track.as_ref().map(track_path);
                if same && (now.position - expected as f64 / 1e6).abs() > SEEK_SECONDS {
                    let _ = Player::seeked(emitter, (now.position * 1e6) as i64).await;
                }
            }

            Update::Cover(key, image) => {
                let Some(directory) = directory.clone() else {
                    continue;
                };
                let old = lock(&state).file.clone();
                let name = key.clone();
                let Ok(Some(file)) = tokio::task::spawn_blocking(move || write_cover(&directory, &name, &image)).await else {
                    continue;
                };
                let playing = {
                    let mut shared = lock(&state);
                    shared.art = Some((key.clone(), format!("file://{}", encode(&file))));
                    shared.file = Some(file.clone());
                    shared.now.track.as_ref().is_some_and(|t| t.cover == key)
                };
                if let Some(old) = old.filter(|old| *old != file) {
                    let _ = std::fs::remove_file(old);
                }
                if playing {
                    let _ = player.get().await.metadata_changed(player.signal_emitter()).await;
                }
            }
        }
    }
}

// ---- the cover as a file, which is how the desktop wants it ---------------

/// `~/.cache/venus/mpris`, or where XDG_CACHE_HOME says.
fn cover_directory() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    let directory = cache.join("venus").join("mpris");
    std::fs::create_dir_all(&directory).ok()?;
    Some(directory)
}

/// The files are called `<process>-<cover>.jpg`.  Removes those of
/// programs which are not running any more.
fn sweep(directory: &Path) {
    let Ok(files) = std::fs::read_dir(directory) else {
        return;
    };
    for file in files.flatten() {
        let name = file.file_name();
        let pid = name.to_str().and_then(|n| n.strip_suffix(".jpg")).and_then(|n| n.split_once('-')).and_then(|(pid, _)| pid.parse::<u32>().ok());
        if pid.is_some_and(|pid| pid != std::process::id() && !Path::new("/proc").join(pid.to_string()).exists()) {
            let _ = std::fs::remove_file(file.path());
        }
    }
}

fn write_cover(directory: &Path, key: &str, image: &DynamicImage) -> Option<PathBuf> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    // another cover is another file: desktops keep what they have
    // loaded from an address
    let file = directory.join(format!("{}-{:016x}.jpg", std::process::id(), hasher.finish()));
    let small = if image.width() > COVER_PIXELS || image.height() > COVER_PIXELS { image.thumbnail(COVER_PIXELS, COVER_PIXELS) } else { image.clone() };
    let mut out = std::io::BufWriter::new(std::fs::File::create(&file).ok()?);
    small.to_rgb8().write_with_encoder(JpegEncoder::new_with_quality(&mut out, 88)).ok()?;
    Some(file)
}

/// A path as it is written in an address.
fn encode(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.as_os_str().as_encoded_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(*byte as char),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(encode(Path::new("/home/a b/ñ.jpg")), "/home/a%20b/%C3%B1.jpg");
    }

    #[test]
    fn metadata_and_position() {
        let track = Track { id: Some(7), title: "So What".to_owned(), artists: vec!["Miles Davis".to_owned()], length: 100.0, cover: "k".to_owned(), ..Track::default() };
        let now = Now { state: PlayState::Pause, track: Some(track), position: 250.0, queue: 3, ..Now::default() };
        let mut shared = Shared { now, at: Instant::now(), art: Some(("other".to_owned(), "file:///x.jpg".to_owned())), file: None };
        // never past the end
        assert_eq!(shared.position(), 100_000_000);
        let map = shared.metadata();
        assert!(map.contains_key("mpris:trackid") && map.contains_key("xesam:title") && map.contains_key("mpris:length"));
        // the cover of another album is not this one's
        assert!(!map.contains_key("mpris:artUrl") && !map.contains_key("xesam:album"));
        shared.art = Some(("k".to_owned(), "file:///x.jpg".to_owned()));
        assert!(shared.metadata().contains_key("mpris:artUrl"));

        shared.now = Now::default();
        assert_eq!(shared.metadata().len(), 1);
        assert_eq!(shared.position(), 0);
    }
}
