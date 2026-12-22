# venus

A terminal client for [MPD](https://www.musicpd.org/) in tabs, with
cover art, metadata and everything the
[MPD with Tidal and Qobuz](https://github.com/prietus/mpd-streaming)
offers.  With a plain MPD, everything except Tidal and Qobuz works as
well.

![venus in kitty: the queue, the cover of what is playing and the meters](docs/venus.webp)

| | Tab | |
|---|---|---|
| `1` | Queue | what is playing, large, with the queue and a meter |
| `2` | Library | the directories of MPD: local music, Tidal and Qobuz |
| `3` | Albums | all albums (local and your favorites in Tidal and Qobuz) |
| `4` | Artists | all album artists; each one opens its albums |
| `5` | Tidal | Home, For You, Explore, genres, moods, HiRes, mixes, new releases, your albums, artists, playlists, tracks |
| `6` | Qobuz | Discover (new releases, most streamed, press awards, Qobuzissime, ideal discography, playlists), your albums, artists, playlists, tracks |
| `7` | Playlists | stored playlists, also those of Tidal and Qobuz; rename, delete, edit |
| `8` | Search | albums, artists and songs: local, in all of Tidal and in all of Qobuz |
| `9` | Lyrics | lyrics which follow the song, from Tidal or lrclib.net |
| `0` | Info | all tags of a song, its album (credits, label) and its artist (biography) |
| | Server | outputs, replay gain, crossfade, statistics |
| `T` | Stats | what was played and how much of what, as numbers and charts; what is in the library |

The tabs Tidal and Qobuz are there only if MPD is configured for that
service: venus asks MPD which streams it plays (`urlhandlers`), and
then looks for the library of each among the directories.  The keys
follow the tabs which are shown, so with one service `0` is Server and
with none `5` is Playlists; with both, Server is reached with `Tab`.

- **Search** finds albums, artists and songs at once, grouped.  `/`
  searches for words, `ctrl-f` by artist, album, title, genre and year.
  `m` searches for the same everywhere, in the local music only, in
  Tidal only or in Qobuz only.
  An album opens with its tracks, an artist with all albums and, from
  Tidal, top tracks, radio, similar artists and singles.  Each edition
  of an album in Tidal is an album of its own, marked `◆`; what is
  from Qobuz is marked `●`.  Yellow marks are better than CD quality.
- **Info** (`i` on any song): every tag MPD has, the format of the file
  and what the DAC gets; from [MusicBrainz](https://musicbrainz.org)
  the release, label, genres and credits; from Wikipedia the biography
  of the artist, in your language (`VENUS_LANG=es`).  What is from
  Tidal or Qobuz is asked there instead (through MPD, which has the
  account): the review of the album, who plays what in the track, the
  biography and similar artists, and from Qobuz the label, awards and
  booklet too; where they have no biography, MusicBrainz and Wikipedia
  are asked as well.  These are asked only while the tab is open, like
  the lyrics.  There, `E` shows the other albums of the label (Qobuz),
  `B` opens the booklet and `C` the cover in its full size, both with
  the viewer of the desktop.
- **Stats** (`T`): how long and how much was listened to, by day,
  week, month or year and by the hours of the week; the artists,
  albums, songs and genres with the most time; the decades the music
  is from, where it came from (Tidal, Qobuz, local files, radio) and
  in which quality it was decoded.  `[` and `]` choose the time it is
  about (7 days to all time), `←` `→` the page, `j` `k` scroll the
  rankings.  MPD must write down what it plays (see below); the page
  Library, with the genres and decades of the music MPD has, needs
  nothing.  The charts are drawn with pixels where the terminal shows
  images, like the meters, and with characters where it does not.
- `t` narrows any list while you type.
- `A` shows the whole album of a song, `e` everything of its artist,
  `r` a radio of songs like it (Tidal).
- `f` makes a song, an album or an artist of Tidal or Qobuz a favorite
  (`♥`), or not, and so a mix of Tidal; `F` does that with the album,
  artist or mix which is shown.  Saved mixes are in Tidal › Mixes &
  Radio.
- `a` adds to the queue, `w` right after what is playing, `o` replaces
  the queue.  `p` adds to a playlist or to a new one (in Tidal or
  Qobuz, if the name begins with `Tidal: ` or `Qobuz: `).  `S` saves
  the queue, `Z` shuffles it.
- Covers with the Kitty graphics protocol, Sixel, the iTerm2 protocol
  or Unicode half blocks.
- `✓ bit-perfect` next to the format of what is playing, when the DAC
  gets the samples of the song untouched.  Only MPD knows that, so it
  shows only with an MPD which tells (see below); Info and Server show
  the format in which the song is decoded and the one the DAC gets.
- Meters (`v`, `V`): needles, crossed needles, loudness history,
  spectrum, stereo image, levels.  MPD must have a `fifo` output; see
  below.
- Nothing waits: lists load in the background, and the playback keys
  always work.

## Build and run

    cargo build --release

The program is `target/release/venus`.  It needs Rust 1.90 or newer.

On Arch Linux, [contrib/arch/PKGBUILD](contrib/arch/PKGBUILD) makes the
package `venus-git` from what is on GitHub:

    cd contrib/arch && makepkg -si

    venus                      # MPD_HOST / MPD_PORT, or localhost:6600
    venus bee.local
    venus password@host:6601
    venus --vu bee.local:6603 --meter spectrum bee.local

`venus --help` lists the options; `VENUS_PROTOCOL`, `VENUS_VU`,
`VENUS_METER`, `VENUS_DOTS`, `VENUS_MPRIS` and `VENUS_LANG` set
defaults.  Press `?` for the keys.

Inside tmux, covers and meters drawn with pixels need
`set -g allow-passthrough on`.

## The meters

MPD gives its audio to visualizers through a pipe.  Add this to
`mpd.conf`:

    audio_output {
        type    "fifo"
        name    "VU meter"
        path    "/tmp/mpd.fifo"
        format  "44100:16:2"
    }

If venus runs on the machine of MPD (`localhost` or a socket), it reads
that pipe.  From another machine it asks
[mpdvu](https://github.com/prietus/mpdvu), which runs next to MPD and
sends only the levels, on port 6601.  `--vu` (or `VENUS_VU`) chooses
something else:

    venus --vu /run/mpd/vu.fifo
    venus --vu bee.local:6603 bee.local
    venus --vu off

A pipe has one reader: where mpdvu is running, use it also locally
(`--vu localhost`), or both get only pieces of the audio.  The spectrum
and the stereo image take mpdvu 0.2.0 or newer when they come from it.

`v` goes to the next meter and `V` to the one before; after the last
one there is none.  `--meter` (or `VENUS_METER`) says which to start
with: `needles`, `crossed`, `history`, `spectrum`, `mirror`, `curve`,
`scope`, `vu` or `off`.

Where the terminal shows images (Kitty graphics, Sixel, iTerm2) the
meters are drawn with pixels, like those of
[hasklets](https://github.com/prietus/hasklets); elsewhere, or with
`--dots`, with braille dots and block characters.  `M` switches between
the two.  Kitty graphics is the one made for this: a terminal on the
same machine gets each frame through shared memory.  Sixel and iTerm2
take a whole picture each time, so there the meters move a little less
smoothly.  The dial with a needle is that of
[mopytui](https://github.com/prietus/mopytui).

## The colours

Without a theme venus has the colours of the terminal and no background
of its own, so it looks like everything else there.  A theme brings its
own colours, for the text, the meters and the charts alike:

| | |
|---|---|
| dark | `gruvbox-dark`, `nord`, `tokyo-night`, `catppuccin-mocha` |
| light | `gruvbox-light`, `solarized-light`, `catppuccin-latte`, `rose-pine-dawn` |

`P` goes to the next one and `O` to the one before; `terminal` is the
one without a theme.  `--theme NAME` (or `VENUS_THEME`) says which to
start with:

    venus --theme tokyo-night
    export VENUS_THEME=catppuccin-latte

A theme needs a terminal with 24-bit colours.

## The cover in motion

Where the terminal shows images, the cover of the main screen can move
while music plays: `X` goes to the next move and `W` to the one before.

| | |
|---|---|
| `record` | round, turning like a record (33⅓ turns in a minute) |
| `spin`, `flip` | around itself like a coin; `flip` shows its back |
| `swing`, `float`, `heartbeat` | rocking on its base, up and down, or beating |
| `wave`, `shine` | rippling like a flag, or a band of light crossing it |

`still` is the cover as it is, and what venus starts with unless
`--cover MOVE` (or `VENUS_COVER`) says otherwise.  When the music
pauses the cover stands still.  The moves are those of
[livefetch](https://github.com/prietus/livefetch).

## The media keys and the desktop (Linux)

While venus runs on Linux, it is a media player of the desktop
([MPRIS](https://specifications.freedesktop.org/mpris-spec/latest/),
`org.mpris.MediaPlayer2.venus` on the session bus): the media keys,
the media controls of GNOME, KDE and others, bars like waybar, and
`playerctl` show the song with its cover and can play, pause, skip,
seek, set the volume, random and repeat.  MPD may be on another
machine: the desktop talks to venus, and venus to MPD.

    playerctl -p venus metadata
    playerctl -p venus play-pause

`--no-mpris` or `VENUS_MPRIS=0` turns this off.  Without a session bus
(a console, a remote shell) there is nothing to turn off.  The cover is
given to the desktop as a file in `~/.cache/venus/mpris`, which is
removed when venus ends.

## What MPD does not tell (yet)

The client only speaks the MPD protocol.  Some things which Tidal and
Qobuz know do not come through it, so they are missing or approximate
here:

- An MPD which does not tell the Tidal ids of albums and artists (the
  tags `TIDAL_ALBUMID` and `TIDAL_ARTISTID`) knows albums by artist and
  title only: editions with the same title are shown together, top
  tracks, radio and similar artists exist only for the artists you
  follow, and a search cannot be limited to the albums and artists of
  one place.
- Without the command `tidalfavorite`, only songs can be favorites;
  without `tidalid`, the albums, artists and mixes in the directories
  of Tidal (e.g. in Home) can not.  For Qobuz these are
  `qobuzfavorite` and `qobuzid`.
- Whether playback is bit-perfect, and the format the device really
  gets: the lines `audio` and `bitperfect` of `outputs` in the MPD
  with Tidal and Qobuz.  Without them nothing is claimed, and "To the
  DAC" is the format of the song as MPD plays it.
- An MPD which does not tell the Qobuz ids of albums and artists (the
  tags `QOBUZ_ALBUMID` and `QOBUZ_ARTISTID`) knows the albums of Qobuz
  by artist and title only: two editions with the same title are shown
  as one album, and an artist has no compilations, live albums and
  singles from Qobuz.  Such an MPD also asks Qobuz when only the local
  music is wanted (and then leaves out what Qobuz answers), so opening
  a local album can take a few seconds the first time.
- Without the commands `tidalinfo` and `qobuzinfo`, Info asks
  MusicBrainz and Wikipedia about the music of Tidal and Qobuz as
  well, by the names of album and artist, and Lyrics asks lrclib.net
  only.  The albums of a label need the line `QOBUZ_LABELID` of
  `qobuzinfo` and the directory `Label/ID` of the Qobuz plugin.
- Tidal's reviews and biographies are in English, Qobuz's in the
  language of the account.
- What was played: MPD forgets it.  The MPD with Tidal and Qobuz writes
  it down with `history_file "~/.local/state/mpd/history"` in mpd.conf
  (the command `history`), from the day that line is there; without
  it, Stats shows the library only.  A song counts as played when half
  of it was heard, or four minutes; the time counts in any case.
  Tidal tells no genres, so its songs are missing in the genres.
- An MPD which does not have the playlists of Qobuz as stored
  playlists (`Qobuz Favorites`, `Qobuz: …`) shows the favorites and
  playlists of Qobuz, but can not change them.

## License

MIT; see [LICENSE](LICENSE).
