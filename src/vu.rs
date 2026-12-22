//! The VU meter: where the levels come from, and how a needle moves.
//!
//! The audio of MPD only leaves it through a `fifo` output, a pipe on
//! the machine MPD runs on.  A client on that machine reads the pipe;
//! a client anywhere else asks [mpdvu](https://github.com/prietus/mpdvu),
//! which reads the pipe there and sends just the levels over UDP.
//!
//! The ballistics and the dial are those of mopytui's analog meter; the
//! other meters are those of hasklets, and what feeds them (the bands
//! of the spectrum and the stereo image) is worked out as mpdvu does,
//! so that a meter looks the same read from the pipe or from mpdvu.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::mpd::{Addr, Target};

/// The port of mpdvu.
const PORT: u16 = 6601;

/// The pipe which the documentation of mpdvu (and of most visualizers)
/// tells MPD to write to, as 44100:16:2.
const FIFO: &str = "/tmp/mpd.fifo";

/// Nobody reads the audio while the meter is not on the screen.
const WANTED_FOR: Duration = Duration::from_secs(1);

/// Without news for this long, there is silence.
const FRESH_FOR: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Fifo(PathBuf),
    /// `host:port` of mpdvu.
    Remote(String),
}

impl Source {
    /// `off`, `fifo`, a path, or `host[:port]`.
    pub fn parse(spec: &str) -> Option<Source> {
        match spec {
            "off" | "none" => None,
            "fifo" => Some(Source::Fifo(FIFO.into())),
            _ if spec.starts_with('/') => Some(Source::Fifo(spec.into())),
            _ if spec.rsplit_once(':').is_some_and(|(_, p)| p.parse::<u16>().is_ok()) => Some(Source::Remote(spec.to_owned())),
            _ => Some(Source::Remote(format!("{spec}:{PORT}"))),
        }
    }

    /// The pipe if MPD is on this machine, else mpdvu on the machine
    /// of MPD.
    pub fn auto(target: &Target) -> Option<Source> {
        match &target.addr {
            Addr::Unix(_) => Some(Source::Fifo(FIFO.into())),
            Addr::Tcp(host, _) if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") => {
                cfg!(unix).then(|| Source::Fifo(FIFO.into()))
            }
            Addr::Tcp(host, _) if host.contains(':') => Some(Source::Remote(format!("[{host}]:{PORT}"))),
            Addr::Tcp(host, _) => Some(Source::Remote(format!("{host}:{PORT}"))),
        }
    }

    pub fn label(&self) -> String {
        match self {
            Source::Fifo(path) => path.display().to_string(),
            Source::Remote(addr) => format!("mpdvu at {addr}"),
        }
    }
}

/// The meters there are, in the order `v` goes through them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A dial with a needle for each channel.
    Needles,
    /// One dial where the two needles cross.
    Crossed,
    /// The loudness of the last seconds.
    History,
    /// A bar for each band of frequencies.
    Spectrum,
    /// Those bars, growing from the middle.
    Mirror,
    /// The spectrum as a curve.
    Curve,
    /// The stereo image: the left channel drawn against the right.
    Scope,
    /// A row of segments for each channel.
    Segments,
}

impl Kind {
    pub const ALL: [Kind; 8] =
        [Kind::Needles, Kind::Crossed, Kind::History, Kind::Spectrum, Kind::Mirror, Kind::Curve, Kind::Scope, Kind::Segments];

    /// What it is called on the command line; the names of hasklets.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Needles => "needles",
            Kind::Crossed => "crossed",
            Kind::History => "history",
            Kind::Spectrum => "spectrum",
            Kind::Mirror => "mirror",
            Kind::Curve => "curve",
            Kind::Scope => "scope",
            Kind::Segments => "vu",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Kind::Needles => "needles",
            Kind::Crossed => "crossed needles",
            Kind::History => "loudness of the last seconds",
            Kind::Spectrum => "spectrum",
            Kind::Mirror => "mirrored spectrum",
            Kind::Curve => "spectrum as a curve",
            Kind::Scope => "stereo image",
            Kind::Segments => "level of each channel",
        }
    }

    pub fn parse(name: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.name() == name)
    }

    fn index(self) -> usize {
        Kind::ALL.iter().position(|kind| *kind == self).unwrap_or(0)
    }

    /// The one after this, if any.
    pub fn next(self) -> Option<Kind> {
        Kind::ALL.get(self.index() + 1).copied()
    }

    pub fn previous(self) -> Option<Kind> {
        self.index().checked_sub(1).map(|i| Kind::ALL[i])
    }

    fn need(self) -> Need {
        match self {
            Kind::Spectrum | Kind::Mirror | Kind::Curve => Need::Bands,
            Kind::Scope => Need::Scope,
            _ => Need::Levels,
        }
    }
}

/// What a meter takes besides the levels.  The spectrum and the stereo
/// image are only worked out while a meter shows them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Need {
    #[default]
    Levels,
    Bands,
    Scope,
}

impl Need {
    /// How to ask mpdvu for it.
    fn request(self) -> &'static [u8] {
        match self {
            Need::Levels => b"mpdvu 1 subscribe",
            Need::Bands => b"mpdvu 1 subscribe bands",
            Need::Scope => b"mpdvu 1 subscribe scope",
        }
    }
}

/// Bands of the spectrum.
pub const BANDS: usize = 28;

/// What the bands are spread over, evenly to the ear: from this
/// frequency to that one.
pub const BANDS_HZ: (f32, f32) = (45.0, 16000.0);
/// The levels of a band at 0 and at 1, in dB.
pub const BANDS_DB: (f32, f32) = (-54.0, -6.0);

/// Frames of the stereo image shown at once: those of four messages
/// of mpdvu, so that it leaves a trail.
const TRAIL: usize = 256;

#[derive(Default)]
struct Levels {
    /// Linear, 0 to 1, left and right.
    rms: [f32; 2],
    /// The highest peak since the meter last looked, so none is missed.
    peak: [f32; 2],
    at: Option<Instant>,
    wanted: Option<Instant>,
    need: Need,
    /// The level of each band, 0 to 1, low notes first.
    bands: Vec<f32>,
    /// How alike the two channels are, -1 to 1.
    alike: f32,
    /// Frames (left, right, -1 to 1) since the meter last looked, the
    /// oldest first.
    frames: Vec<(f32, f32)>,
    /// When the last bands or frames came.
    fed: Option<Instant>,
}

#[derive(Default)]
struct Shared(Mutex<Levels>);

impl Shared {
    fn wanted(&self) -> bool {
        self.0.lock().unwrap().wanted.is_some_and(|t| t.elapsed() < WANTED_FOR)
    }

    fn push(&self, rms: [f32; 2], peak: [f32; 2]) {
        let mut levels = self.0.lock().unwrap();
        levels.rms = rms;
        for ch in 0..2 {
            levels.peak[ch] = levels.peak[ch].max(peak[ch]);
        }
        levels.at = Some(Instant::now());
    }

    fn need(&self) -> Need {
        self.0.lock().unwrap().need
    }

    fn push_bands(&self, bands: Vec<f32>) {
        let mut levels = self.0.lock().unwrap();
        levels.bands = bands;
        levels.fed = Some(Instant::now());
    }

    fn push_scope(&self, alike: f32, frames: impl IntoIterator<Item = (f32, f32)>) {
        let mut levels = self.0.lock().unwrap();
        levels.alike = alike;
        levels.frames.extend(frames);
        let extra = levels.frames.len().saturating_sub(TRAIL);
        levels.frames.drain(..extra);
        levels.fed = Some(Instant::now());
    }

    /// What mpdvu sends, each with a sequence number after its name:
    ///
    /// - `mpdvu 1 <seq> <peak> <rms> [<peak> <rms> ...]`, a pair for
    ///   each channel, 0 to 1;
    /// - `mpdvu-bands 1 <seq> <level> ...`, 0 to 1;
    /// - `mpdvu-scope 1 <seq> <correlation> <left> <right> ...`, -1 to 1.
    fn push_message(&self, datagram: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(datagram) else {
            return false;
        };
        let mut words = text.split_ascii_whitespace();
        let what = words.next();
        if words.next() != Some("1") || words.next().is_none_or(|s| s.parse::<u64>().is_err()) {
            return false;
        }

        let Ok(values) = words.map(|w| w.parse::<f32>()).collect::<Result<Vec<f32>, _>>() else {
            return false;
        };
        if values.iter().any(|v| !v.is_finite()) {
            return false;
        }

        match what {
            Some("mpdvu") if values.len() >= 2 && values.len() % 2 == 0 => {
                let values: Vec<f32> = values.iter().map(|v| v.clamp(0.0, 1.0)).collect();
                // mono goes to both needles
                let right = if values.len() >= 4 { 2 } else { 0 };
                self.push([values[1], values[right + 1]], [values[0], values[right]]);
                true
            }
            Some("mpdvu-bands") if !values.is_empty() && values.len() <= 256 => {
                self.push_bands(values.iter().map(|v| v.clamp(0.0, 1.0)).collect());
                true
            }
            Some("mpdvu-scope") if values.len() % 2 == 1 => {
                let frames = values[1..].chunks_exact(2).map(|f| (f[0].clamp(-1.0, 1.0), f[1].clamp(-1.0, 1.0)));
                self.push_scope(values[0].clamp(-1.0, 1.0), frames);
                true
            }
            _ => false,
        }
    }
}

/// Bottom of the scale in dBFS; the top is 0 dBFS, digital full scale.
pub const MIN_DB: f32 = -48.0;

fn to_db(amplitude: f32) -> f32 {
    if amplitude <= 0.0 { MIN_DB } else { (20.0 * amplitude.log10()).max(MIN_DB) }
}

/// What the meter shows for left and right, in dBFS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vu {
    /// RMS level: rises at once, falls steadily.
    pub level: [f32; 2],
    /// Sample peak, held briefly and then released.
    pub peak: [f32; 2],
}

struct Ballistics {
    vu: Vu,
    held: [f32; 2],
}

impl Default for Ballistics {
    fn default() -> Self {
        Ballistics { vu: Vu { level: [MIN_DB; 2], peak: [MIN_DB; 2] }, held: [0.0; 2] }
    }
}

impl Ballistics {
    fn step(&mut self, rms_db: [f32; 2], peak_db: [f32; 2], dt: f32) -> Vu {
        const FALL_DB_PER_S: f32 = 30.0;
        const PEAK_HOLD_S: f32 = 0.8;
        const PEAK_FALL_DB_PER_S: f32 = 24.0;

        for ch in 0..2 {
            let level = &mut self.vu.level[ch];
            *level = rms_db[ch].max(*level - FALL_DB_PER_S * dt).clamp(MIN_DB, 0.0);

            let peak = &mut self.vu.peak[ch];
            if peak_db[ch] >= *peak {
                *peak = peak_db[ch];
                self.held[ch] = 0.0;
            } else {
                self.held[ch] += dt;
                if self.held[ch] > PEAK_HOLD_S {
                    *peak -= PEAK_FALL_DB_PER_S * dt;
                }
            }
            *peak = peak.max(self.vu.level[ch]).clamp(MIN_DB, 0.0);
        }
        self.vu
    }
}

/// RMS level which reads 0 VU, in dBFS.  Studio gear lines 0 VU up
/// around -18 dBFS; music as it is mastered today would pin the needle
/// there.
const REF_DBFS: f32 = -12.0;

/// The dial ends at +3 VU.
pub const TOP: f32 = 3.0;

/// A VU needle takes about 300 ms to get (99% of the way) to a new level.
const NEEDLE_TAU_S: f32 = 0.065;

/// Position on the dial of a level in VU, from 0 (at rest) to 1
/// (+3 VU): proportional to the voltage, like a real meter, so the
/// marks crowd together at the low end.
pub fn deflection(vu: f32) -> f32 {
    10f32.powf((vu - TOP) / 20.0).clamp(0.0, 1.05)
}

fn needle_step(at: f32, target: f32, dt: f32) -> f32 {
    at + (target - at) * (1.0 - (-dt / NEEDLE_TAU_S).exp())
}

/// How a band of the curve moves in `dt` seconds, as that of hasklets:
/// up quickly, but not at once (half of the way in a sixtieth of a
/// second), down evenly (the whole scale in 0.7 s), and the line of
/// where it was much more slowly.  Takes and returns where it was and
/// where it is.
fn curve_step((held, shown): (f32, f32), fresh: f32, dt: f32) -> (f32, f32) {
    let shown = if fresh > shown { shown + (fresh - shown) * (1.0 - 0.5f32.powf(60.0 * dt)) } else { fresh.max(shown - 1.4 * dt) };
    (shown.max(held - 0.22 * dt), shown)
}

/// Messages of mpdvu in a second: what hasklets counts the falls of
/// its meters in, turned here into time.
const MESSAGES_PER_S: f32 = 21.5;

/// A point of the history every so often: some six seconds across a
/// meter sixty cells wide.
const HISTORY_STEP_S: f32 = 0.05;
const HISTORY_POINTS: usize = 400;

pub struct Meter {
    shared: Arc<Shared>,
    pub source: Source,
    kind: Kind,
    /// When that kind was chosen.
    since: Instant,
    ballistics: Ballistics,
    last: Option<Instant>,
    /// Has the source ever sent anything?
    seen: bool,

    /// Is audio coming?
    pub live: bool,
    /// Where each needle is on its dial, 0 to 1.
    pub needles: [f32; 2],
    pub vu: Vu,
    /// For each band, where it was a moment ago and where it is, 0 to 1.
    pub bands: Vec<(f32, f32)>,
    /// The loudest peak and the RMS of the channels, linear, at even
    /// steps of time; the newest last.
    pub history: VecDeque<(f32, f32)>,
    loudest: f32,
    owed: f32,
    /// Frames of the stereo image (left, right), the newest first.
    pub trail: VecDeque<(f32, f32)>,
    /// How alike the channels are, -1 to 1.
    pub alike: f32,
    /// How much louder the right channel is than the left, in dB.
    pub balance: f32,
    /// Do the bands or the stereo image come, when asked for?
    fed: bool,
}

impl Meter {
    /// Starts the task which reads the source while the meter is wanted.
    pub fn new(source: Source) -> Meter {
        let meter = Meter::unfed(source);
        let shared = meter.shared.clone();
        match meter.source.clone() {
            #[cfg(unix)]
            Source::Fifo(path) => {
                tokio::spawn(fifo_loop(shared.clone(), path));
            }
            #[cfg(not(unix))]
            Source::Fifo(_) => {}
            Source::Remote(addr) => {
                tokio::spawn(remote_loop(shared.clone(), addr));
            }
        }
        meter
    }

    /// A meter which nothing feeds.
    fn unfed(source: Source) -> Meter {
        Meter {
            shared: Arc::new(Shared::default()),
            source,
            kind: Kind::Needles,
            since: Instant::now(),
            ballistics: Ballistics::default(),
            last: None,
            seen: false,
            live: false,
            needles: [0.0; 2],
            vu: Vu { level: [MIN_DB; 2], peak: [MIN_DB; 2] },
            bands: Vec::new(),
            history: VecDeque::new(),
            loudest: 0.0,
            owed: 0.0,
            trail: VecDeque::new(),
            alike: 0.0,
            balance: 0.0,
            fed: false,
        }
    }

    /// A meter which nothing feeds.
    #[cfg(test)]
    pub fn new_still() -> Meter {
        Meter::unfed(Source::Remote("still".to_owned()))
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn set_kind(&mut self, kind: Kind) {
        self.kind = kind;
        self.since = Instant::now();
        self.shared.0.lock().unwrap().need = kind.need();
    }

    /// The source sends levels, but not what this meter shows: an
    /// mpdvu older than 0.2.0 has no spectrum, for one.
    pub fn lacking(&self) -> bool {
        self.kind.need() != Need::Levels && self.live && !self.fed && self.since.elapsed() > Duration::from_secs(2)
    }

    /// The meter is on the screen: keep the levels coming.
    pub fn want(&self) {
        self.shared.0.lock().unwrap().wanted = Some(Instant::now());
    }

    pub fn seen(&self) -> bool {
        self.seen
    }

    /// Is anything of the meter away from its rest?
    pub fn moving(&self) -> bool {
        self.needles.iter().any(|n| *n > 0.004)
            || match self.kind {
                Kind::Needles | Kind::Crossed => false,
                Kind::Segments => self.vu.peak.iter().any(|db| *db > MIN_DB),
                Kind::History => self.history.iter().rev().take(200).any(|(peak, rms)| *peak > 0.0 || *rms > 0.0),
                Kind::Spectrum | Kind::Mirror | Kind::Curve => self.bands.iter().any(|(held, now)| *held > 0.0 || *now > 0.0),
                Kind::Scope => !self.trail.is_empty(),
            }
    }

    /// Notices whether the source has answered; cheap enough for
    /// every tick.
    pub fn poll(&mut self) -> bool {
        if !self.seen && self.shared.0.lock().unwrap().at.is_some() {
            self.seen = true;
        }
        self.seen
    }

    /// Moves everything on by the time since the last call; once for
    /// each time the meter is drawn.
    pub fn step(&mut self) {
        let (rms, peak, bands, alike, frames) = {
            let mut levels = self.shared.0.lock().unwrap();
            let peak = std::mem::take(&mut levels.peak);
            let frames = std::mem::take(&mut levels.frames);
            self.live = levels.at.is_some_and(|t| t.elapsed() < FRESH_FOR);
            self.fed = self.live && levels.fed.is_some_and(|t| t.elapsed() < Duration::from_secs(1));
            let bands = if self.fed && self.kind.need() == Need::Bands { levels.bands.clone() } else { Vec::new() };
            if self.live { (levels.rms, peak, bands, levels.alike, frames) } else { ([0.0; 2], [0.0; 2], bands, 0.0, Vec::new()) }
        };

        let now = Instant::now();
        let dt = self.last.map_or(0.0, |t| now.duration_since(t).as_secs_f32()).min(0.5);
        self.last = Some(now);
        let messages = dt * MESSAGES_PER_S;

        self.vu = self.ballistics.step(rms.map(to_db), peak.map(to_db), dt);
        for ch in 0..2 {
            let target = if self.vu.level[ch] <= MIN_DB { 0.0 } else { deflection(self.vu.level[ch] - REF_DBFS) };
            self.needles[ch] = needle_step(self.needles[ch], target, dt);
        }

        self.loudest = self.loudest.max(peak[0]).max(peak[1]);
        self.owed = (self.owed + dt).min(4.0 * HISTORY_STEP_S);
        while self.owed >= HISTORY_STEP_S {
            self.owed -= HISTORY_STEP_S;
            self.history.push_back((self.loudest, ((rms[0] * rms[0] + rms[1] * rms[1]) / 2.0).sqrt()));
            self.loudest = 0.0;
        }
        let extra = self.history.len().saturating_sub(HISTORY_POINTS);
        self.history.drain(..extra);

        // a band goes up at once and comes down a step at a time, and
        // the mark of where it was more slowly
        if self.bands.len() != bands.len() && !bands.is_empty() {
            self.bands = vec![(0.0, 0.0); bands.len()];
        }
        let curve = self.kind == Kind::Curve;
        for (i, (held, shown)) in self.bands.iter_mut().enumerate() {
            let fresh = bands.get(i).copied().unwrap_or(0.0);
            if curve {
                (*held, *shown) = curve_step((*held, *shown), fresh, dt);
                continue;
            }
            *shown = fresh.max(*shown * 0.82f32.powf(messages));
            *held = fresh.max(*held - 0.012 * messages);
            if *shown < 0.004 {
                *shown = 0.0;
            }
        }

        if self.live && self.kind == Kind::Scope {
            if !frames.is_empty() {
                let power = |side: fn(&(f32, f32)) -> f32| frames.iter().map(|f| side(f) * side(f)).sum::<f32>();
                let (left, right) = (power(|f| f.0), power(|f| f.1));
                if left > 1e-9 && right > 1e-9 {
                    let balance = (10.0 * (right / left).log10()).clamp(-12.0, 12.0);
                    self.balance += (balance - self.balance) * (1.0 - 0.92f32.powf(messages));
                }
                self.alike += (alike - self.alike) * (1.0 - 0.8f32.powf(messages));
            }
            for frame in frames {
                self.trail.push_front(frame);
            }
            self.trail.truncate(TRAIL);
        } else {
            // the image fades out instead of freezing
            self.trail.truncate(self.trail.len().saturating_sub(TRAIL / 8));
        }
    }
}

/// RMS and peak of each channel of 16 bit stereo frames.
fn measure(frames: &[u8]) -> ([f32; 2], [f32; 2]) {
    let (mut sum, mut peak, mut n) = ([0.0f64; 2], [0.0f32; 2], 0usize);
    for frame in frames.chunks_exact(4) {
        for ch in 0..2 {
            let sample = i16::from_le_bytes([frame[ch * 2], frame[ch * 2 + 1]]) as f32 / 32768.0;
            sum[ch] += (sample * sample) as f64;
            peak[ch] = peak[ch].max(sample.abs());
        }
        n += 1;
    }
    let n = n.max(1) as f64;
    ([(sum[0] / n).sqrt() as f32, (sum[1] / n).sqrt() as f32], peak)
}

/// The rate of the audio in the pipe.
const RATE: f32 = 44_100.0;

/// The spectrum as mpdvu works it out: how loud each band of
/// frequencies is in the last stretch of audio, the channels mixed.
struct Spectrum {
    /// The last samples, as many as the window; the oldest first.
    heard: Vec<f32>,
    /// What each sample is multiplied by, so the ends of the stretch
    /// fade out.
    fade: Vec<f32>,
}

impl Spectrum {
    fn new() -> Spectrum {
        // some 46 ms, in a number of samples which is a power of two
        let window = ((RATE * 0.0464) as usize).next_power_of_two();
        let fade = (0..window).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (window - 1) as f32).cos()).collect();
        Spectrum { heard: vec![0.0; window], fade }
    }

    /// Takes in 16 bit stereo frames.
    fn hear(&mut self, frames: &[u8]) {
        for frame in frames.chunks_exact(4) {
            let left = i16::from_le_bytes([frame[0], frame[1]]) as f32;
            let right = i16::from_le_bytes([frame[2], frame[3]]) as f32;
            self.heard.push((left + right) / 65536.0);
        }
        let extra = self.heard.len() - self.fade.len();
        self.heard.drain(..extra);
    }

    /// The level of each band, 0 to 1: bands as wide as each other to
    /// the ear, from 45 Hz to 16 kHz; -54 dB at the bottom and -6 dB
    /// at the top.
    fn bands(&self) -> Vec<f32> {
        let n = self.fade.len();
        let mut re: Vec<f32> = self.heard.iter().zip(&self.fade).map(|(x, w)| x * w).collect();
        let mut im = vec![0.0f32; n];
        fft(&mut re, &mut im);
        // how loud a tone at each frequency is, 0 to 1
        let loud: Vec<f32> = (0..n / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt() * 4.0 / n as f32).collect();
        let hz = RATE / n as f32;
        let (low, top) = (BANDS_HZ.0, BANDS_HZ.1.min(RATE / 2.0 * 0.95));
        let edge = |j: usize| low * (top / low).powf(j as f32 / BANDS as f32);
        (0..BANDS)
            .map(|j| {
                let lo = ((edge(j) / hz) as usize).max(1).min(n / 2 - 1);
                let hi = ((edge(j + 1) / hz) as usize).max(lo + 1).min(n / 2);
                let peak = loud[lo..hi].iter().fold(1e-7f32, |a, b| a.max(*b));
                ((20.0 * peak.log10() - BANDS_DB.0) / (BANDS_DB.1 - BANDS_DB.0)).clamp(0.0, 1.0)
            })
            .collect()
    }
}

/// The frequencies in a number of samples which is a power of two, in
/// place.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    // each sample goes where the bits of its place, reversed, say
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut size = 2;
    while size <= n {
        let angle = -2.0 * std::f32::consts::PI / size as f32;
        for start in (0..n).step_by(size) {
            for k in 0..size / 2 {
                let (sin, cos) = (angle * k as f32).sin_cos();
                let (a, b) = (start + k, start + k + size / 2);
                let (tr, ti) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        size <<= 1;
    }
}

/// The stereo image of 16 bit stereo frames, as mpdvu sends it: how
/// alike the two channels are, from -1 (opposite) through 0 (nothing
/// to do with each other) to 1 (the same), and 64 of the frames, taken
/// at even steps.
fn image(frames: &[u8]) -> (f32, Vec<(f32, f32)>) {
    const POINTS: usize = 64;

    let count = frames.len() / 4;
    let at = |i: usize| {
        let f = &frames[i * 4..i * 4 + 4];
        (i16::from_le_bytes([f[0], f[1]]) as f32 / 32768.0, i16::from_le_bytes([f[2], f[3]]) as f32 / 32768.0)
    };
    let (mut ll, mut rr, mut lr) = (0f64, 0f64, 0f64);
    for i in 0..count {
        let (l, r) = at(i);
        ll += (l * l) as f64;
        rr += (r * r) as f64;
        lr += (l * r) as f64;
    }
    let alike = if ll > 0.0 && rr > 0.0 { (lr / (ll * rr).sqrt()) as f32 } else { 0.0 };
    let points = POINTS.min(count);
    (alike, (0..points).map(|i| at(i * count / points)).collect())
}

#[cfg(unix)]
async fn fifo_loop(shared: Arc<Shared>, path: PathBuf) {
    use tokio::io::AsyncReadExt;

    /// 1/25 s of 44100:16:2.
    const WINDOW: usize = 44_100 / 25 * 4;

    loop {
        if !shared.wanted() {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }

        let Ok(mut pipe) = tokio::net::unix::pipe::OpenOptions::new().open_receiver(&path) else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };

        let mut buffer = vec![0u8; 16384];
        let mut pending: Vec<u8> = Vec::new();
        let mut spectrum = Spectrum::new();
        while shared.wanted() {
            match tokio::time::timeout(Duration::from_millis(500), pipe.read(&mut buffer)).await {
                // nothing is written while MPD is paused
                Err(_) => {}
                Ok(Ok(n)) if n > 0 => {
                    pending.extend_from_slice(&buffer[..n]);
                    let whole = pending.len() / WINDOW * WINDOW;
                    for window in pending[..whole].chunks_exact(WINDOW) {
                        let (rms, peak) = measure(window);
                        shared.push(rms, peak);
                        match shared.need() {
                            Need::Levels => {}
                            Need::Bands => {
                                spectrum.hear(window);
                                shared.push_bands(spectrum.bands());
                            }
                            Need::Scope => {
                                let (alike, frames) = image(window);
                                shared.push_scope(alike, frames);
                            }
                        }
                    }
                    pending.drain(..whole);
                }
                // nobody writes to the pipe any more
                Ok(_) => {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    break;
                }
            }
        }
    }
}

async fn remote_socket(addr: &str) -> std::io::Result<tokio::net::UdpSocket> {
    let mut last = std::io::Error::new(std::io::ErrorKind::NotFound, "no address");
    for target in tokio::net::lookup_host(addr).await? {
        let local = if target.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = tokio::net::UdpSocket::bind(local).await?;
        match socket.connect(target).await {
            Ok(()) => return Ok(socket),
            Err(e) => last = e,
        }
    }
    Err(last)
}

async fn remote_loop(shared: Arc<Shared>, addr: String) {
    /// mpdvu forgets a client which has not asked for 10 seconds.
    const ASK_EVERY: Duration = Duration::from_secs(3);

    loop {
        if !shared.wanted() {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }

        let Ok(socket) = remote_socket(&addr).await else {
            tokio::time::sleep(Duration::from_secs(3)).await;
            continue;
        };

        let mut asked: Option<(Instant, Need)> = None;
        let mut buffer = [0u8; 4096];
        while shared.wanted() {
            // again every few seconds, and at once when another meter
            // takes something else
            let need = shared.need();
            if asked.is_none_or(|(at, what)| at.elapsed() >= ASK_EVERY || what != need) {
                if socket.send(need.request()).await.is_err() {
                    break;
                }
                asked = Some((Instant::now(), need));
            }

            // nothing comes while MPD is paused: wake up regularly to
            // ask again and to notice that the meter is gone or changed
            match tokio::time::timeout(Duration::from_millis(250), socket.recv(&mut buffer)).await {
                Err(_) => {}
                Ok(Ok(n)) => {
                    shared.push_message(&buffer[..n]);
                }
                // nobody listens on that port
                Ok(Err(_)) => break,
            }
        }

        if shared.wanted() {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(spec: &str) -> Target {
        Target::parse(Some(spec))
    }

    #[test]
    fn sources() {
        assert_eq!(Source::parse("off"), None);
        assert_eq!(Source::parse("fifo"), Some(Source::Fifo("/tmp/mpd.fifo".into())));
        assert_eq!(Source::parse("/run/x.fifo"), Some(Source::Fifo("/run/x.fifo".into())));
        assert_eq!(Source::parse("bee.local"), Some(Source::Remote("bee.local:6601".into())));
        assert_eq!(Source::parse("bee.local:6603"), Some(Source::Remote("bee.local:6603".into())));

        assert_eq!(Source::auto(&target("bee.local:6600")), Some(Source::Remote("bee.local:6601".into())));
        assert_eq!(Source::auto(&target("/run/mpd/socket")), Some(Source::Fifo("/tmp/mpd.fifo".into())));
        #[cfg(unix)]
        assert_eq!(Source::auto(&target("localhost")), Some(Source::Fifo("/tmp/mpd.fifo".into())));
    }

    #[test]
    fn messages() {
        let shared = Shared::default();
        assert!(shared.push_message(b"mpdvu 1 7 1.0 0.5 0.25 0.125"));
        assert!(shared.push_message(b"mpdvu 1 8 0.5 0.5 0.25 0.125\n"));
        {
            let levels = shared.0.lock().unwrap();
            assert_eq!(levels.rms, [0.5, 0.125]);
            // the highest peak since the meter last looked
            assert_eq!(levels.peak, [1.0, 0.25]);
        }

        for bad in ["", "hello", "mpdvu 2 1 0.5 0.5", "mpdvu 1 1 0.5", "mpdvu 1 1 x y", "mpdvu 1 1 nan 0.5", "mpdvu-bands 1 1", "mpdvu-scope 1 1 0.5 0.1", "mpdvu-other 1 1 0.5 0.5"] {
            assert!(!shared.push_message(bad.as_bytes()), "{bad}");
        }

        // mono
        let shared = Shared::default();
        assert!(shared.push_message(b"mpdvu 1 1 0.8 0.4"));
        assert_eq!(shared.0.lock().unwrap().rms, [0.4, 0.4]);

        // the spectrum and the stereo image
        assert!(shared.push_message(b"mpdvu-bands 1 2 0.000 0.500 1.000 7"));
        assert!(shared.push_message(b"mpdvu-scope 1 2 -0.250 0.100 -0.200 0.300 -3"));
        let levels = shared.0.lock().unwrap();
        assert_eq!(levels.bands, [0.0, 0.5, 1.0, 1.0]);
        assert_eq!(levels.alike, -0.25);
        assert_eq!(levels.frames, [(0.1, -0.2), (0.3, -1.0)]);
    }

    #[test]
    fn kinds() {
        for kind in Kind::ALL {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
        assert_eq!(Kind::parse("nothing"), None);
        assert_eq!(Kind::Needles.previous(), None);
        assert_eq!(Kind::Needles.next(), Some(Kind::Crossed));
        assert_eq!(Kind::Segments.next(), None);
        assert_eq!(Kind::Curve.need(), Need::Bands);
        assert_eq!(Kind::Scope.need().request(), b"mpdvu 1 subscribe scope");
    }

    fn tone(hz: f32, right: f32, frames: usize) -> Vec<u8> {
        (0..frames)
            .flat_map(|i| {
                let v = (2.0 * std::f32::consts::PI * hz * i as f32 / RATE).sin() * 0.5;
                [((v * 32767.0) as i16).to_le_bytes(), ((v * right * 32767.0) as i16).to_le_bytes()].concat()
            })
            .collect()
    }

    #[test]
    fn a_tone_lights_one_band() {
        let mut spectrum = Spectrum::new();
        assert!(spectrum.bands().iter().all(|v| *v == 0.0));

        spectrum.hear(&tone(1000.0, 1.0, 4096));
        let bands = spectrum.bands();
        assert_eq!(bands.len(), BANDS);
        let loudest = (0..BANDS).max_by(|a, b| bands[*a].total_cmp(&bands[*b])).unwrap();
        // 1 kHz is a little over half way from 45 Hz to 16 kHz, to the ear
        assert!((13..=16).contains(&loudest), "{loudest}");
        assert!(bands[loudest] > 0.9);
        assert!(bands[2] < 0.1 && bands[BANDS - 2] < 0.1);
    }

    #[test]
    fn the_stereo_image() {
        let (alike, frames) = image(&tone(440.0, 1.0, 2048));
        assert!(alike > 0.999);
        assert_eq!(frames.len(), 64);
        assert!(frames.iter().all(|(l, r)| (l - r).abs() < 0.001));

        let (alike, _) = image(&tone(440.0, -1.0, 2048));
        assert!(alike < -0.999);
        assert_eq!(image(&[]), (0.0, Vec::new()));
    }

    #[test]
    fn a_meter_moves_and_comes_to_rest() {
        let shared = Arc::new(Shared::default());
        let mut meter = Meter {
            shared: shared.clone(),
            source: Source::Fifo("/nowhere".into()),
            kind: Kind::Needles,
            since: Instant::now(),
            ballistics: Ballistics::default(),
            last: None,
            seen: false,
            live: false,
            needles: [0.0; 2],
            vu: Vu { level: [MIN_DB; 2], peak: [MIN_DB; 2] },
            bands: Vec::new(),
            history: VecDeque::new(),
            loudest: 0.0,
            owed: 0.0,
            trail: VecDeque::new(),
            alike: 0.0,
            balance: 0.0,
            fed: false,
        };
        assert!(!meter.poll() && !meter.moving());

        meter.set_kind(Kind::Spectrum);
        assert_eq!(shared.need(), Need::Bands);
        shared.push([0.25, 0.25], [0.5, 0.5]);
        shared.push_bands(vec![0.5; BANDS]);
        meter.step();
        assert!(meter.poll() && meter.live && meter.moving() && !meter.lacking());
        assert_eq!(meter.bands[0], (0.5, 0.5));

        meter.set_kind(Kind::Scope);
        shared.push([0.25, 0.25], [0.5, 0.5]);
        shared.push_scope(1.0, vec![(0.1, 0.2), (0.3, 0.6)]);
        meter.step();
        // the newest first, and the right channel twice as loud: 6 dB
        assert_eq!(meter.trail, [(0.3, 0.6), (0.1, 0.2)]);
        assert!(meter.balance >= 0.0 && meter.alike >= 0.0);
    }

    #[test]
    fn pcm() {
        // left: full scale square wave; right: silence
        let frames: Vec<u8> = (0..100).flat_map(|i| {
            let left: i16 = if i % 2 == 0 { i16::MAX } else { i16::MIN + 1 };
            [left.to_le_bytes(), 0i16.to_le_bytes()].concat()
        }).collect();
        let (rms, peak) = measure(&frames);
        assert!((rms[0] - 1.0).abs() < 0.001 && (peak[0] - 1.0).abs() < 0.001);
        assert_eq!((rms[1], peak[1]), (0.0, 0.0));
    }

    #[test]
    fn needle_follows_the_voltage_and_takes_its_time() {
        assert!((deflection(TOP) - 1.0).abs() < 1e-6);
        assert!((deflection(-3.0) - 0.5).abs() < 0.01);
        assert!(deflection(-20.0) < 0.08);

        // about 300 ms to get there
        let mut at = 0.0;
        for _ in 0..30 {
            at = needle_step(at, 1.0, 0.01);
        }
        assert!(at > 0.98 && at <= 1.0);
        assert!(needle_step(0.0, 1.0, 0.05) < 0.6);
    }

    #[test]
    fn the_curve_moves_softly() {
        // up: most of the way in a frame, but not all of it, however
        // the frames are spaced
        let (held, shown) = curve_step((0.0, 0.0), 0.8, 0.05);
        assert!(shown > 0.6 && shown < 0.8 && held == shown, "{shown}");
        let in_steps = (0..3).fold((0.0, 0.0), |at, _| curve_step(at, 0.8, 0.05 / 3.0));
        assert!((in_steps.1 - shown).abs() < 1e-4);

        // down: evenly, and the line of where it was stays behind
        let (held, shown) = curve_step((0.8, 0.8), 0.0, 0.1);
        assert!((shown - 0.66).abs() < 1e-4 && (held - 0.778).abs() < 1e-4);
        let (held, shown) = curve_step((held, shown), 0.6, 0.1);
        assert!((shown - 0.6).abs() < 1e-4 && held > shown);
        // and it ends at rest
        assert_eq!((0..200).fold((0.8, 0.8), |at, _| curve_step(at, 0.0, 0.05)), (0.0, 0.0));
    }

    #[test]
    fn level_falls_steadily_and_the_peak_is_held() {
        let mut b = Ballistics::default();
        let vu = b.step([-6.0; 2], [-3.0; 2], 0.0);
        assert_eq!((vu.level[0], vu.peak[0]), (-6.0, -3.0));
        let vu = b.step([MIN_DB; 2], [MIN_DB; 2], 0.5);
        assert_eq!((vu.level[0], vu.peak[0]), (-21.0, -3.0));
        let vu = b.step([MIN_DB; 2], [MIN_DB; 2], 0.5);
        assert!(vu.peak[0] < -3.0);
    }
}
