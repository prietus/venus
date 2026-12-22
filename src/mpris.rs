//! MPRIS: venus as a media player of the desktop, on Linux.
//!
//! While venus runs, it is `org.mpris.MediaPlayer2.venus` on the
//! session bus (D-Bus), so that the media keys, the media controls of
//! the desktop and tools like `playerctl` show what MPD plays and
//! control it.  MPD may be on another machine: the desktop talks to
//! venus, and venus to MPD.
//!
//! What is told ([`Now`]) and what is asked for ([`Command`]) know
//! nothing of D-Bus; the rest is [`bus`], on Linux only.

// elsewhere nobody asks and nobody is told
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use crate::model::{PlayState, Song, Status};

/// What the desktop asks for.  Times are seconds.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    /// This much forward, or backward.
    Seek(f64),
    /// To this place in the song.
    SetPosition(f64),
    /// From 0 to 1.
    Volume(f64),
    Shuffle(bool),
    Loop(Loop),
    Quit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Loop {
    #[default]
    None,
    Track,
    Playlist,
}

impl Loop {
    pub fn name(self) -> &'static str {
        match self {
            Loop::None => "None",
            Loop::Track => "Track",
            Loop::Playlist => "Playlist",
        }
    }

    pub fn parse(name: &str) -> Option<Loop> {
        [Loop::None, Loop::Track, Loop::Playlist].into_iter().find(|l| l.name() == name)
    }
}

/// The song which is playing, as the desktop is told.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// What MPD calls it in the queue.
    pub id: Option<u32>,
    /// Where it is from, if that is an address.
    pub url: String,
    pub title: String,
    pub artists: Vec<String>,
    pub album: String,
    pub album_artists: Vec<String>,
    pub number: Option<u32>,
    pub disc: Option<u32>,
    pub genres: Vec<String>,
    pub date: String,
    /// Seconds; 0 if it has no end (a radio).
    pub length: f64,
    /// The name of its cover, see [`Song::cover_key`].
    pub cover: String,
}

/// What the desktop is told about the player.
#[derive(Clone, Debug, PartialEq)]
pub struct Now {
    pub state: PlayState,
    pub looping: Loop,
    pub shuffle: bool,
    /// From 0 to 1; `None`: the output has no volume control.
    pub volume: Option<f64>,
    pub track: Option<Track>,
    /// How many songs are in the queue.
    pub queue: usize,
    /// Seconds into the song when this was made.
    pub position: f64,
}

impl Default for Now {
    fn default() -> Now {
        Now { state: PlayState::Stop, looping: Loop::None, shuffle: false, volume: None, track: None, queue: 0, position: 0.0 }
    }
}

impl Now {
    /// `None`: MPD is not there.
    pub fn of(status: Option<&Status>, song: Option<&Song>) -> Now {
        let Some(status) = status else {
            return Now::default();
        };
        let stopped = status.state == PlayState::Stop;
        Now {
            state: status.state,
            looping: match (status.repeat, status.single) {
                (true, true) => Loop::Track,
                (true, false) => Loop::Playlist,
                _ => Loop::None,
            },
            shuffle: status.random,
            volume: status.volume.map(|v| (v as f64 / 100.0).clamp(0.0, 1.0)),
            track: song.filter(|_| !stopped).map(|song| Track::of(song, status)),
            queue: status.queue_len,
            position: if stopped { 0.0 } else { status.elapsed() as f64 },
        }
    }

    pub fn can_seek(&self) -> bool {
        self.track.as_ref().is_some_and(|t| t.length > 0.0)
    }
}

impl Track {
    fn of(song: &Song, status: &Status) -> Track {
        let list = |all: &[String], one: &str| -> Vec<String> {
            if !all.is_empty() {
                all.to_vec()
            } else if one.is_empty() {
                Vec::new()
            } else {
                vec![one.to_owned()]
            }
        };
        let length = if status.duration > 0.0 { status.duration } else { song.duration.unwrap_or(0.0) };
        Track {
            id: song.id,
            url: if song.uri.contains("://") { song.uri.clone() } else { String::new() },
            title: song.title().to_owned(),
            artists: list(&song.artists, &song.artist),
            album: song.album.clone(),
            album_artists: list(&[], &song.album_artist),
            number: song.track,
            disc: song.disc,
            genres: song.tags.iter().filter(|(k, v)| k.eq_ignore_ascii_case("genre") && !v.is_empty()).map(|(_, v)| v.clone()).collect(),
            date: song.date.clone(),
            length: length as f64,
            cover: song.cover_key(),
        }
    }
}

impl Command {
    /// What MPD is told to do, as it is now; nothing if that makes no
    /// sense (e.g. to seek while nothing plays).
    pub fn commands(&self, now: &Now) -> Vec<String> {
        let stopped = now.state == PlayState::Stop;
        let one = |command: &str| vec![command.to_owned()];
        let to = |seconds: f64| vec![format!("seekcur {seconds:.3}")];
        match self {
            Command::Play => match now.state {
                PlayState::Stop => one("play"),
                PlayState::Pause => one("pause 0"),
                PlayState::Play => Vec::new(),
            },
            Command::Pause if now.state == PlayState::Play => one("pause 1"),
            Command::Pause => Vec::new(),
            Command::PlayPause if stopped => one("play"),
            Command::PlayPause => one("pause"),
            Command::Stop => one("stop"),
            Command::Next => one("next"),
            Command::Previous => one("previous"),
            Command::Seek(_) | Command::SetPosition(_) if !now.can_seek() => Vec::new(),
            Command::Seek(by) => {
                let (at, length) = (now.position + by, now.track.as_ref().map_or(0.0, |t| t.length));
                // past the end is the next song
                if at >= length { one("next") } else { to(at.max(0.0)) }
            }
            Command::SetPosition(at) => {
                let length = now.track.as_ref().map_or(0.0, |t| t.length);
                if (0.0..=length).contains(at) { to(*at) } else { Vec::new() }
            }
            Command::Volume(_) if now.volume.is_none() => Vec::new(),
            Command::Volume(volume) => vec![format!("setvol {}", (volume.clamp(0.0, 1.0) * 100.0).round() as u32)],
            Command::Shuffle(on) => vec![format!("random {}", *on as u8)],
            Command::Loop(looping) => {
                let (repeat, single) = match looping {
                    Loop::None => (0, 0),
                    Loop::Track => (1, 1),
                    Loop::Playlist => (1, 0),
                };
                vec![format!("repeat {repeat}"), format!("single {single}")]
            }
            Command::Quit => Vec::new(),
        }
    }
}

#[cfg(target_os = "linux")]
mod bus;
#[cfg(target_os = "linux")]
pub use bus::{Handle, start};

/// Nothing, where there is no MPRIS.
#[cfg(not(target_os = "linux"))]
mod none {
    use std::sync::Arc;

    use image::DynamicImage;
    use tokio::sync::mpsc::UnboundedSender;

    use super::Now;
    use crate::worker::Event;

    pub struct Handle(());

    impl Handle {
        pub fn tell(&self, _now: Now) {}
        pub fn cover(&self, _key: &str, _image: Arc<DynamicImage>) {}
        pub fn close(&self) {}
    }

    pub fn start(_events: UnboundedSender<Event>) -> Option<Handle> {
        None
    }
}
#[cfg(not(target_os = "linux"))]
pub use none::{Handle, start};

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(lines: &[&str]) -> Vec<(String, String)> {
        lines.iter().map(|l| l.split_once(": ").map(|(k, v)| (k.to_owned(), v.to_owned())).unwrap()).collect()
    }

    fn playing() -> (Status, Song) {
        let status = Status::parse(&pairs(&[
            "volume: 40", "repeat: 1", "random: 1", "single: 0", "playlistlength: 12", "state: play", "song: 3", "songid: 17",
            "elapsed: 61.5", "duration: 240.25",
        ]));
        let song = pairs(&[
            "file: tidal://track/123", "Title: Blue in Green", "Artist: Miles Davis", "Artist: Bill Evans", "Album: Kind of Blue",
            "AlbumArtist: Miles Davis", "Track: 3", "Disc: 1", "Date: 1959", "Genre: Jazz", "Time: 240", "Id: 17",
        ]);
        let song = crate::model::parse_entries(&song, "").into_iter().find_map(|e| e.song().cloned()).unwrap();
        (status, song)
    }

    #[test]
    fn what_is_told() {
        let (status, song) = playing();
        let now = Now::of(Some(&status), Some(&song));
        assert_eq!(now.state, PlayState::Play);
        assert_eq!(now.looping, Loop::Playlist);
        assert!(now.shuffle);
        assert_eq!(now.volume, Some(0.4));
        assert_eq!(now.queue, 12);
        assert!((now.position - 61.5).abs() < 0.5, "{}", now.position);
        let track = now.track.as_ref().unwrap();
        assert_eq!(track.id, Some(17));
        assert_eq!(track.url, "tidal://track/123");
        assert_eq!(track.title, "Blue in Green");
        assert_eq!(track.artists, ["Miles Davis", "Bill Evans"]);
        assert_eq!(track.album_artists, ["Miles Davis"]);
        assert_eq!((track.number, track.disc), (Some(3), Some(1)));
        assert_eq!(track.genres, ["Jazz"]);
        assert!((track.length - 240.25).abs() < 0.01);
        assert!(now.can_seek());

        // no MPD: nothing plays
        assert_eq!(Now::of(None, Some(&song)), Now::default());
        // stopped: the song of the queue is not playing
        let stopped = Status::parse(&pairs(&["state: stop", "playlistlength: 12", "song: 3"]));
        let now = Now::of(Some(&stopped), Some(&song));
        assert_eq!((now.track, now.volume, now.looping), (None, None, Loop::None));
    }

    #[test]
    fn what_mpd_is_told() {
        let (status, song) = playing();
        let now = Now::of(Some(&status), Some(&song));
        let now = Now { position: 60.0, ..now };
        let run = |command: Command, now: &Now| command.commands(now).join("; ");

        assert_eq!(run(Command::Play, &now), "");
        assert_eq!(run(Command::Pause, &now), "pause 1");
        assert_eq!(run(Command::PlayPause, &now), "pause");
        assert_eq!(run(Command::Next, &now), "next");
        assert_eq!(run(Command::Seek(5.0), &now), "seekcur 65.000");
        assert_eq!(run(Command::Seek(-90.0), &now), "seekcur 0.000");
        assert_eq!(run(Command::Seek(500.0), &now), "next");
        assert_eq!(run(Command::SetPosition(12.5), &now), "seekcur 12.500");
        assert_eq!(run(Command::SetPosition(999.0), &now), "");
        assert_eq!(run(Command::Volume(0.555), &now), "setvol 56");
        assert_eq!(run(Command::Volume(7.0), &now), "setvol 100");
        assert_eq!(run(Command::Shuffle(false), &now), "random 0");
        assert_eq!(run(Command::Loop(Loop::Track), &now), "repeat 1; single 1");
        assert_eq!(run(Command::Loop(Loop::None), &now), "repeat 0; single 0");

        let paused = Now { state: PlayState::Pause, ..now.clone() };
        assert_eq!(run(Command::Play, &paused), "pause 0");
        assert_eq!(run(Command::Pause, &paused), "");

        let stopped = Now::default();
        assert_eq!(run(Command::Play, &stopped), "play");
        assert_eq!(run(Command::PlayPause, &stopped), "play");
        assert_eq!(run(Command::Seek(5.0), &stopped), "");
        assert_eq!(run(Command::Volume(0.5), &stopped), "");

        // a radio has no end to seek to
        let radio = Now { track: Some(Track { length: 0.0, ..now.track.clone().unwrap() }), ..now };
        assert_eq!(run(Command::Seek(5.0), &radio), "");
        assert_eq!(Loop::parse("Playlist"), Some(Loop::Playlist));
        assert_eq!(Loop::parse("playlist"), None);
    }
}
