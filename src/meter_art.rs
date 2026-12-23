//! The meters drawn with pixels, where the terminal shows images
//! (kitty, sixel, iTerm2); they look like those of hasklets.  Where it
//! does not, [`crate::meters`] draws them with dots.
//!
//! A meter is drawn into a [`Pixmap`] as large as its cells are on the
//! screen and sent as an image each time it has changed.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::{Rect, Size};
use ratatui_image::Image;
use ratatui_image::errors::Errors;
use ratatui_image::picker::{Capability, Picker, ProtocolType};
use ratatui_image::protocol::Protocol;
use ratatui_image::protocol::kitty::Kitty;
use ratatui_image::protocol::sixel::Sixel;

use crate::gfx::{Paint, Pixmap, Point, arc};
use crate::meters::{CROSSED_MARKS, CURVE_DB, CURVE_HZ, VU_MARKS, VU_MINOR_MARKS, across, bands, bend, lift, nodes, up};
use crate::theme;
use crate::vu::{self, Kind, Meter};

/// The id of the image of the meter in kitty: always the same one, so
/// that each frame replaces the one before instead of piling up in the
/// terminal.  The charts have the ones after it.
const IMAGE_ID: u32 = 0x2a56_554d;

/// The most pixels of an image for kitty: through shared memory,
/// compressed, and as plain text through the terminal's input.  A
/// larger meter is drawn smaller and scaled up by the terminal.
const PIXELS_SHARED: usize = 700_000;
const PIXELS_COMPRESSED: usize = 300_000;
const PIXELS_AS_TEXT: usize = 120_000;
/// The most for iTerm2, which gets a PNG each time.
const PIXELS_ITERM2: usize = 1_000_000;

/// Sixel and iTerm2 take a whole picture each time, which is slow:
/// no more of them than one in this time.
const SLOW_STEP: Duration = Duration::from_millis(70);

// The colours of the meters where the terminal has its own ones; a
// theme brings others.
const ACCENT: Paint = Paint(110, 166, 245, 1.0);
const RED: Paint = Paint(240, 100, 118, 1.0);
const GREEN: Paint = Paint(126, 206, 128, 1.0);
const AMBER: Paint = Paint(232, 184, 96, 1.0);
/// On the background of the terminal, light or dark.
const FAINT: Paint = Paint(132, 140, 156, 0.9);

fn accent() -> Paint {
    theme::current().paint(|p| p.accent).unwrap_or(ACCENT)
}

fn red() -> Paint {
    theme::current().paint(|p| p.red).unwrap_or(RED)
}

fn green() -> Paint {
    theme::current().paint(|p| p.green).unwrap_or(GREEN)
}

fn amber() -> Paint {
    theme::current().paint(|p| p.yellow).unwrap_or(AMBER)
}

fn faint() -> Paint {
    theme::current().paint(|p| p.faint).map_or(FAINT, |paint| paint.alpha(0.9))
}

/// What a dial with needles is drawn with.  It has no face of its own:
/// the terminal shows through, so the colours are chosen for a dark or
/// for a light one.
struct Ink {
    needle: Paint,
    /// The needle of the right channel, where the two share a dial.
    other: Paint,
    scale: Paint,
    red: Paint,
}

impl Ink {
    fn on(light: bool) -> Ink {
        let theme = theme::current();
        if let (Some(needle), Some(scale)) = (theme.paint(|p| p.text), theme.paint(|p| p.faint)) {
            Ink { needle, other: accent(), scale, red: red() }
        } else if light {
            Ink { needle: Paint(30, 34, 44, 1.0), other: Paint(28, 104, 208, 1.0), scale: Paint(84, 92, 108, 0.9), red: Paint(208, 52, 74, 1.0) }
        } else {
            Ink { needle: Paint(236, 240, 247, 1.0), other: accent(), scale: Paint(170, 178, 194, 0.85), red: red() }
        }
    }
}

/// How many times the screen has been drawn.
static SCREENS: AtomicU64 = AtomicU64::new(0);

/// Before the screen is drawn.
pub fn next_screen() {
    SCREENS.fetch_add(1, Ordering::Relaxed);
}

pub struct MeterArt {
    /// The id of the image in kitty.
    id: u32,
    /// What a picture which stands still shows, see [`MeterArt::still`].
    key: Option<u64>,
    protocol: ProtocolType,
    /// The size of a cell in pixels.
    cell: (u16, u16),
    tmux: bool,
    compress: bool,
    shared_memory: bool,
    /// Does the user want pixels?
    pub on: bool,
    /// Has sending an image failed?
    broken: bool,
    /// The background of the terminal, as far as it is known.
    ground: [u8; 3],
    /// When the last image was made, and whether a newer one waits.
    sent: Option<Instant>,
    waiting: bool,
    /// What is on the screen: where, its pixels, and the image.
    place: Rect,
    last: Vec<u8>,
    shown: Option<Protocol>,
    /// The screen it was drawn on last, and whether what it shows is
    /// a sixel which does not erase its cells first.
    screen: u64,
    bare: bool,
}

impl MeterArt {
    pub fn new(picker: &Picker, on: bool) -> MeterArt {
        let font = picker.font_size();
        let has = |cap: Capability| picker.capabilities().contains(&cap);
        MeterArt {
            id: IMAGE_ID,
            key: None,
            protocol: picker.protocol_type(),
            cell: (font.width.max(1), font.height.max(1)),
            tmux: picker.tmux_detected(),
            compress: has(Capability::KittyCompression),
            shared_memory: has(Capability::KittySharedMemory),
            on,
            broken: false,
            ground: ground(picker),
            sent: None,
            waiting: false,
            place: Rect::default(),
            last: Vec::new(),
            shown: None,
            screen: 0,
            bare: false,
        }
    }

    /// Another image on the same terminal, e.g. a chart: the `n`th.
    pub fn another(&self, n: u32) -> MeterArt {
        MeterArt {
            id: IMAGE_ID + 1 + n,
            key: None,
            protocol: self.protocol,
            cell: self.cell,
            tmux: self.tmux,
            compress: self.compress,
            shared_memory: self.shared_memory,
            on: self.on,
            broken: false,
            ground: self.ground,
            sent: None,
            waiting: false,
            place: Rect::default(),
            last: Vec::new(),
            shown: None,
            screen: 0,
            bare: false,
        }
    }

    /// What is behind the pictures: the background of the theme, or
    /// that of the terminal.
    fn backdrop(&self) -> [u8; 3] {
        theme::current().ground().unwrap_or(self.ground)
    }

    /// Is that background light?
    pub fn light(&self) -> bool {
        let [r, g, b] = self.backdrop();
        0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 140.0
    }

    /// A picture which stands still: `paint` draws it on a canvas
    /// (it gets the size of a cell there) when `key`, which tells
    /// what it shows, or its place is another than before.  `false`
    /// if this terminal shows no images.
    pub fn still(&mut self, f: &mut Frame, rect: Rect, key: u64, paint: impl FnOnce(&mut Pixmap, f32, f32)) -> bool {
        if !self.active() || rect.width == 0 || rect.height == 0 {
            return false;
        }
        // another theme, another picture
        let key = key ^ (theme::index() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        if self.key == Some(key) && self.place == rect {
            if let Some(protocol) = &self.shown {
                f.render_widget(Image::new(protocol), rect);
                return true;
            }
        }
        let (mut p, cw, ch) = self.canvas(rect.width, rect.height);
        paint(&mut p, cw, ch);
        self.key = Some(key);
        // at once, however little time has passed since the last one
        self.shown = None;
        self.show(f, rect, p)
    }

    /// A picture which moves: `paint` draws it on a canvas for these
    /// cells (and may put another of the same size in its place).
    /// Also where the meters are drawn with dots.  `false` if this
    /// terminal shows no images.
    pub fn moving(&mut self, f: &mut Frame, rect: Rect, paint: impl FnOnce(&mut Pixmap)) -> bool {
        if !self.available() || rect.width == 0 || rect.height == 0 {
            return false;
        }
        let (mut p, _, _) = self.canvas(rect.width, rect.height);
        paint(&mut p);
        self.key = None;
        self.show(f, rect, p)
    }

    /// Does a new picture go over whatever is in its cells, a popup
    /// too?  Kitty's is behind the text.
    pub fn paints_over(&self) -> bool {
        self.protocol != ProtocolType::Kitty
    }

    /// Can this terminal show images?
    pub fn available(&self) -> bool {
        self.protocol != ProtocolType::Halfblocks && !self.broken
    }

    pub fn active(&self) -> bool {
        self.on && self.available()
    }

    /// Before the screen is drawn.
    pub fn begin(&mut self) {
        self.waiting = false;
    }

    /// Is the meter on the screen older than what it should show?
    pub fn waiting(&self) -> bool {
        self.waiting
    }

    /// A canvas for these cells and the size of a cell on it.
    fn canvas(&self, cols: u16, rows: u16) -> (Pixmap, f32, f32) {
        // iTerm2 tells the size of a cell in points
        let points = if self.protocol == ProtocolType::Iterm2 { crate::iterm::SCALE as f32 } else { 1.0 };
        let (cw, ch) = (self.cell.0 as f32 * points, self.cell.1 as f32 * points);
        let pixels = cols as f32 * cw * rows as f32 * ch;
        // sixel is as large as its pixels are; the others scale an
        // image to its cells
        let most = match self.protocol {
            ProtocolType::Kitty if self.shared_memory => PIXELS_SHARED,
            ProtocolType::Kitty if self.compress => PIXELS_COMPRESSED,
            ProtocolType::Kitty => PIXELS_AS_TEXT,
            ProtocolType::Iterm2 => PIXELS_ITERM2,
            _ => usize::MAX,
        } as f32;
        let scale = if pixels > most { (most / pixels).sqrt() } else { 1.0 };
        let (cw, ch) = (cw * scale, ch * scale);
        let (w, h) = ((cols as f32 * cw).round().max(1.0) as usize, (rows as f32 * ch).round().max(1.0) as usize);
        (Pixmap::new(w, h), cw, ch)
    }

    /// Puts the canvas on the screen; `false` if that is not possible.
    fn show(&mut self, f: &mut Frame, rect: Rect, mut pixmap: Pixmap) -> bool {
        // was it away, with other things in its cells meanwhile?
        let screen = SCREENS.load(Ordering::Relaxed);
        let back = self.screen + 1 < screen;
        self.screen = screen;
        let moved = self.shown.is_none() || self.place != rect || (back && self.bare);
        let slow = self.protocol != ProtocolType::Kitty;
        if !moved && slow && self.last != pixmap.bytes() && self.sent.is_some_and(|at| at.elapsed() < SLOW_STEP) {
            self.waiting = true;
        } else if moved || self.last != pixmap.bytes() {
            self.sent = Some(Instant::now());
            self.place = rect;
            self.last.clear();
            self.last.extend_from_slice(pixmap.bytes());

            let size = Size::new(rect.width, rect.height);
            let made = match self.protocol {
                ProtocolType::Kitty => {
                    Kitty::new(pixmap.into_image(), size, self.id, self.tmux, self.compress, self.shared_memory).map(Protocol::Kitty)
                }
                ProtocolType::Iterm2 => {
                    // behind its pictures is the terminal, not the theme
                    if let Some(ground) = theme::current().ground() {
                        pixmap.flatten(ground);
                    }
                    crate::iterm::protocol(&pixmap.into_image(), size, self.tmux).ok_or(Errors::NoCap)
                }
                ProtocolType::Sixel => {
                    // sixel knows no translucent pixels
                    pixmap.flatten(self.backdrop());
                    self.bare = !moved && !self.tmux;
                    Sixel::new(pixmap.into_image(), size, self.tmux).map(|mut sixel| {
                        if self.bare {
                            unerased(&mut sixel.data);
                        }
                        Protocol::Sixel(sixel)
                    })
                }
                ProtocolType::Halfblocks => return false,
            };
            match made {
                Ok(protocol) => self.shown = Some(protocol),
                Err(_) => {
                    self.broken = true;
                    self.shown = None;
                    return false;
                }
            }
        }

        match &self.shown {
            Some(protocol) => {
                f.render_widget(Image::new(protocol), rect);
                true
            }
            None => false,
        }
    }
}

/// A sixel comes with the order to erase its cells first, and a
/// terminal may show them empty before the picture is there: it
/// flickers.  Not needed where the picture before is in the same
/// cells, for a sixel of ours has no pixels which let it through.
/// (Not in tmux, where the order is wrapped with the picture.)
fn unerased(data: &mut String) {
    if let Some(picture) = data.find("\x1bP") {
        data.drain(..picture);
    }
}

/// The background of the terminal: what it has answered, or what
/// COLORFGBG tells, or black.
fn ground(picker: &Picker) -> [u8; 3] {
    for cap in picker.capabilities() {
        if let Capability::Background(r, g, b) = cap {
            return [*r, *g, *b];
        }
    }
    let light = std::env::var("COLORFGBG").ok().and_then(|v| v.rsplit(';').next().and_then(|bg| bg.parse::<u8>().ok())).is_some_and(|bg| bg == 7 || bg == 15);
    if light { [255, 255, 255] } else { [0, 0, 0] }
}

/// Draws the meter with pixels; `false` if the dots have to do it.
/// `kind` is the meter which fits, see [`crate::meters::draw`].
pub fn draw(f: &mut Frame, area: Rect, meter: &Meter, kind: Kind, art: &mut MeterArt) -> bool {
    if !art.active() || area.width < 8 || area.height < 2 {
        return false;
    }
    let (cw, ch) = (art.cell.0 as f32, art.cell.1 as f32);

    match kind {
        Kind::Needles => {
            // two dials, as wide as they can use at this height
            let gap = 2u16;
            let most = ((area.height as f32 * ch * 1.75 / cw) as u16).max(12);
            let each = ((area.width - gap) / 2).min(most);
            let cols = 2 * each + gap;
            let rect = Rect::new(area.x + (area.width - cols) / 2, area.y, cols, area.height);
            let (mut p, cw, ch) = art.canvas(cols, area.height);
            let u = unit(ch);
            let (wide, tall) = (each as f32 * cw, p.h as f32);
            let ink = Ink::on(art.light());
            for (ch_index, name) in ["L", "R"].into_iter().enumerate() {
                let x = ch_index as f32 * (each + gap) as f32 * cw;
                dial(&mut p, (x, wide, tall), u, meter.needles[ch_index], name, meter.vu.peak[ch_index] >= -1.0, &ink);
            }
            art.show(f, rect, p)
        }

        Kind::Crossed => {
            // the dial of hasklets is 168 wide and 72 tall, in its own measure
            let c = (area.height as f32 * ch / 72.0).min(area.width as f32 * cw / 168.0);
            let cols = ((168.0 * c / cw).ceil() as u16).clamp(1, area.width);
            let rows = ((72.0 * c / ch).ceil() as u16).clamp(1, area.height);
            let rect = Rect::new(area.x + (area.width - cols) / 2, area.bottom() - rows, cols, rows);
            let (mut p, _, _) = art.canvas(cols, rows);
            crossed(&mut p, meter, &Ink::on(art.light()));
            art.show(f, rect, p)
        }

        Kind::History => {
            let (mut p, cw, ch) = art.canvas(area.width, area.height);
            history(&mut p, meter, cw / 2.0, unit(ch));
            art.show(f, area, p)
        }

        Kind::Spectrum | Kind::Mirror => {
            let (mut p, cw, ch) = art.canvas(area.width, area.height);
            spectrum(&mut p, meter, kind == Kind::Mirror, cw, unit(ch));
            art.show(f, area, p)
        }

        Kind::Curve => {
            // the nodes are a little darker than a dark terminal
            let [r, g, b] = art.backdrop();
            let hole = if art.light() { Paint(255, 255, 255, 1.0) } else { Paint(r / 2, g / 2, b / 2, 1.0) };
            let (mut p, _, ch) = art.canvas(area.width, area.height);
            curve(&mut p, meter, unit(ch), hole);
            art.show(f, area, p)
        }

        Kind::Scope => {
            // a square: as many pixels wide as tall
            let rows = area.height.min((area.width as f32 * cw / ch) as u16);
            let cols = ((rows as f32 * ch / cw).round() as u16).clamp(1, area.width);
            let x = area.x + (area.width - cols) / 2;
            let rect = Rect::new(x, area.y + (area.height - rows) / 2, cols, rows);
            let (mut p, _, ch) = art.canvas(cols, rows);
            scope(&mut p, meter, unit(ch));
            if !art.show(f, rect, p) {
                return false;
            }
            crate::meters::scope_gauges(f, area, x, cols, meter);
            true
        }

        Kind::Segments => {
            let Some((rect, count)) = crate::meters::segments_text(f, area, meter) else {
                return true;
            };
            let (mut p, cw, ch) = art.canvas(rect.width, rect.height);
            segments(&mut p, meter, count, cw, ch);
            art.show(f, rect, p)
        }
    }
}

/// The measure of the lines: 1 where a cell is 18 pixels tall.
fn unit(cell_height: f32) -> f32 {
    (cell_height / 18.0).max(0.6)
}

// ---- a dial with a needle ------------------------------------------------

/// One dial; `place` is its left edge, its width and its height.  The
/// needle pivots below the bottom edge, so only its upper part shows,
/// as on the face of a real meter.
fn dial(p: &mut Pixmap, place: (f32, f32, f32), u: f32, needle: f32, name: &str, hot: bool, ink: &Ink) {
    let (x, w, h) = place;

    let cx = x + w / 2.0;
    let label = (h * 0.105).clamp(6.5 * u, 11.0 * u);
    let tick = label * 0.8;
    // the arc: its top under the labels and the tick marks, its ends
    // `sag` lower, as wide as fits without getting too flat
    let top = label * 2.0 + tick;
    let sag = h * 0.24;
    let half = (w / 2.0 - label * 2.3).min(h * 1.9).max(8.0 * u);
    let theta = (2.0 * (sag / half).atan()).clamp(0.30, 0.90);
    let radius = half / theta.sin();
    let pivot = (cx, top + radius);
    let angle = |frac: f32| -theta + 2.0 * theta * frac;
    let at = |frac: f32, r: f32| -> Point { (pivot.0 + r * angle(frac).sin(), pivot.1 - r * angle(frac).cos()) };

    // the scale: thin up to 0 VU, a thick red band from there to +3
    let zero = vu::deflection(0.0);
    p.stroke(&arc(pivot, radius, angle(0.0), angle(zero)), 1.3 * u, ink.scale);
    p.stroke(&arc(pivot, radius - 1.3 * u, angle(zero), angle(1.0)), 3.6 * u, ink.red);
    for (mark, len) in VU_MARKS.iter().map(|(mark, _)| (*mark, tick)).chain(VU_MINOR_MARKS.iter().map(|mark| (*mark, tick * 0.5))) {
        let frac = vu::deflection(mark);
        p.line(at(frac, radius), at(frac, radius + len), 1.3 * u, if mark >= 0.0 { ink.red } else { ink.scale });
    }
    for (mark, text) in VU_MARKS {
        p.text(at(vu::deflection(mark), radius + tick + label * 0.95), label, text, if mark >= 0.0 { ink.red } else { ink.scale });
    }

    p.text((cx, h * 0.68), label * 1.05, "VU", ink.scale.alpha(0.8));
    p.text((x + 10.0 * u, h - 9.0 * u), label * 0.95, name, ink.scale);
    // the peak lamp lights when a sample gets within 1 dB of full scale
    p.disc((x + w - 10.0 * u, h - 9.0 * u), 2.8 * u, if hot { ink.red } else { ink.scale.alpha(0.35) });

    // the needle: from the pivot to a little past the scale
    let frac = needle.clamp(-0.04, 1.04);
    p.line(at(frac, 0.0), at(frac, radius + tick * 0.7), 1.7 * u, ink.needle);
}

// ---- one dial where the two needles cross --------------------------------

/// The needle of the left channel turns on the right and lies to the
/// left, where its scale is, the one of the right the other way round,
/// and both stand up as it gets louder, so where they cross goes up
/// with the music.
fn crossed(p: &mut Pixmap, meter: &Meter, ink: &Ink) {
    let (w, h) = (p.w as f32, p.h as f32);
    let c = (h / 72.0).min(w / 168.0);

    let cx = w / 2.0;
    // where the needles turn: under the dial, each to one side of the middle
    let (pivot_y, apart, radius) = (h + 6.0 * c, 62.0 * c, 130.0 * c);
    // how far a needle leans from upright: almost flat at rest
    let turn = |side: f32, at: f32| side * (1.396 - at * 0.384);
    let point = |side: f32, r: f32, at: f32| -> Point { (cx - side * apart + r * turn(side, at).sin(), pivot_y - r * turn(side, at).cos()) };
    let run = |side: f32, r: f32, from: f32, to: f32| -> Vec<Point> { (0..=40).map(|i| point(side, r, from + (to - from) * i as f32 / 40.0)).collect() };

    let zero = vu::deflection(0.0);
    for side in [-1.0f32, 1.0] {
        p.stroke(&run(side, radius, 0.0, zero), 0.9 * c, ink.scale);
        p.stroke(&run(side, radius + 0.8 * c, zero, 1.0), 2.4 * c, ink.red);
        for (mark, text) in CROSSED_MARKS {
            let at = vu::deflection(mark);
            let len = if text.is_empty() { 2.4 * c } else { 4.2 * c };
            let paint = if mark >= 0.0 { ink.red } else { ink.scale };
            p.line(point(side, radius, at), point(side, radius + len, at), 0.9 * c, paint);
            if !text.is_empty() {
                p.text(point(side, radius + len + 5.0 * c, at), 6.4 * c, text, paint);
            }
        }
    }

    p.text((cx, 11.0 * c), 6.6 * c, "VU", ink.scale.alpha(0.8));
    let lamp = |ch: usize| if meter.vu.peak[ch] >= -1.0 { ink.red } else { ink.scale.alpha(0.35) };
    p.text((8.0 * c, h - 7.0 * c), 6.2 * c, "L", ink.scale);
    p.disc((16.0 * c, h - 7.0 * c), 1.9 * c, lamp(0));
    p.text((w - 8.0 * c, h - 7.0 * c), 6.2 * c, "R", ink.other);
    p.disc((w - 16.0 * c, h - 7.0 * c), 1.9 * c, lamp(1));

    // the one of the right in the colour of the accent, to tell them apart
    for (ch, side, paint) in [(1, 1.0f32, ink.other), (0, -1.0, ink.needle)] {
        let at = meter.needles[ch].clamp(0.0, 1.04);
        p.line(point(side, 0.0, at), point(side, radius + 2.0 * c, at), 1.2 * c, paint);
    }
}

// ---- the loudness of the last seconds ------------------------------------

/// Where a line through these points is in each pixel column from the
/// first point to the last one.
fn columns(points: &[Point]) -> (usize, Vec<f32>) {
    let Some(first) = points.first() else {
        return (0, Vec::new());
    };
    let x0 = first.0.ceil().max(0.0) as usize;
    let mut tops = Vec::new();
    let mut i = 0;
    loop {
        let x = (x0 + tops.len()) as f32 + 0.5;
        while i + 1 < points.len() && points[i + 1].0 < x {
            i += 1;
        }
        let Some(next) = points.get(i + 1) else {
            break;
        };
        let (a, b) = (points[i], *next);
        let t = if b.0 > a.0 { ((x - a.0) / (b.0 - a.0)).clamp(0.0, 1.0) } else { 0.0 };
        tops.push(a.1 + (b.1 - a.1) * t);
    }
    (x0, tops)
}

/// The newest at the right: the RMS level filled, on a scale of
/// decibels, and a line over it with the peaks.  `step`: the pixels
/// from a point to the next.
fn history(p: &mut Pixmap, meter: &Meter, step: f32, u: f32) {
    let (w, h) = (p.w as f32, p.h as f32);
    let floor = h - 1.0 * u;
    p.line((0.0, floor), (w, floor), 1.0 * u, faint().alpha(0.6));

    // from 0 to 1 up the meter: -40 dB at the bottom, 0 dB at the top
    let up = |v: f32| if v <= 0.0 { 0.0 } else { (1.0 + 20.0 * v.log10() / 40.0).clamp(0.0, 1.0) };
    let y = |v: f32| floor - up(v) * (floor - 2.0 * u);
    let shown = meter.history.len().min((w / step) as usize + 1);
    if shown < 2 {
        return;
    }
    let from = meter.history.len() - shown;
    let x = |i: usize| w - (shown - 1 - i) as f32 * step;
    let peaks: Vec<Point> = meter.history.iter().skip(from).enumerate().map(|(i, (peak, _))| (x(i), y(*peak))).collect();
    let levels: Vec<Point> = meter.history.iter().skip(from).enumerate().map(|(i, (_, rms))| (x(i), y(*rms))).collect();

    let (x0, tops) = columns(&levels);
    p.area(x0, &tops, floor, accent().alpha(0.32));
    p.stroke(&peaks, 1.1 * u, faint());
    p.stroke(&levels, 1.6 * u, accent());
}

// ---- the spectrum --------------------------------------------------------

/// A bar for each band, low notes on the left, with a mark where each
/// one was a moment ago; `mirrored`, they grow from the middle, up and
/// down.
fn spectrum(p: &mut Pixmap, meter: &Meter, mirrored: bool, cell_width: f32, u: f32) {
    let bands = bands(meter);
    let (w, h) = (p.w as f32, p.h as f32);
    let slot = (w / bands.len() as f32).min(4.0 * cell_width);
    let bar = (slot * 0.74).max(1.0);
    let x0 = (w - slot * bands.len() as f32 + slot - bar) / 2.0;
    let tall = if mirrored { h / 2.0 - 1.0 * u } else { h - 1.0 * u };
    let base = if mirrored { h / 2.0 } else { h };
    let mark = (1.3 * u).max(1.0);

    for (i, (held, now)) in bands.iter().enumerate() {
        let x = x0 + i as f32 * slot;
        let up = (lift(*now) * tall).max(1.2 * u);
        if mirrored {
            p.round_rect(x, base - up, bar, 2.0 * up, 1.4 * u, accent());
        } else {
            p.round_rect(x, base - up, bar, up, 1.4 * u, accent());
        }
        if *held > now + 0.03 {
            let at = (lift(*held) * tall).min(tall);
            p.round_rect(x, base - at - mark / 2.0, bar, mark, 0.0, faint());
            if mirrored {
                p.round_rect(x, base + at - mark / 2.0, bar, mark, 0.0, faint());
            }
        }
    }
}

/// The spectrum as the curve of an equaliser, as hasklets draws it: a
/// line through the bands, filled under it, a thin line where it was a
/// moment ago, and nodes which ride on it; behind it, where there is
/// room, the frequencies and the decibels.  `hole`: what the nodes are
/// filled with.
fn curve(p: &mut Pixmap, meter: &Meter, u: f32, hole: Paint) {
    let bands = bands(meter);
    let (w, h) = (p.w as f32, p.h as f32);
    let text = 7.0 * u;
    let labelled = h >= 64.0 * u && w >= 240.0 * u;
    // the numbers are under the nodes which lie on the floor
    let (left, bottom) = if labelled { (2.22 * text + 5.0 * u, text + 7.5 * u) } else { (0.0, 1.0 * u) };
    let (x0, top, floor) = (left.ceil() as usize, 2.0 * u, h - bottom);
    let columns = p.w.saturating_sub(x0);
    if columns < 2 || floor - top < 2.0 {
        return;
    }
    let (from, wide) = (x0 as f32, columns as f32);
    let y = |v: f32| floor - v.clamp(0.0, 1.0) * (floor - top);
    let thin = (0.7 * u).max(1.0);

    if labelled {
        let (grid, name) = (faint().alpha(0.24), faint().alpha(0.95));
        for (hz, label) in CURVE_HZ {
            let x = from + across(hz) * wide;
            p.line((x, top), (x, floor), thin, grid);
            p.text((x, floor + 6.0 * u + text / 2.0), text, label, name);
        }
        for db in CURVE_DB {
            let at = y(up(db));
            // dashes, but for the line in the middle
            let (dash, step) = if db == -24.0 { (wide, wide) } else { (2.0 * u, 5.0 * u) };
            let mut x = from;
            while x < w {
                p.line((x, at), ((x + dash).min(w), at), thin, grid);
                x += step;
            }
            p.text(((left - 4.0 * u) / 2.0, at), text, &format!("{db:.0}"), name);
        }
        // its frame, a side at a time: a line costs what it spans
        let corners = [(from, top), (w - 1.0, top), (w - 1.0, floor), (from, floor), (from, top)];
        for side in corners.windows(2) {
            p.line(side[0], side[1], thin, faint().alpha(0.3));
        }
    } else {
        p.line((0.0, floor), (w, floor), thin, faint().alpha(0.3));
    }

    let line = |pick: fn(&(f32, f32)) -> f32| -> Vec<Point> {
        let values: Vec<f32> = bands.iter().map(pick).collect();
        bend(&values, columns).into_iter().enumerate().map(|(i, v)| (from + i as f32 + 0.5, y(v))).collect()
    };
    // a point every few pixels is enough for a line, and much less work
    let stride = ((1.5 * u) as usize).max(1);
    let fewer = |points: &[Point]| -> Vec<Point> {
        points.iter().enumerate().filter(|(i, _)| i % stride == 0 || i + 1 == points.len()).map(|(_, point)| *point).collect()
    };
    let now = line(|band| band.1);
    let tops: Vec<f32> = now.iter().map(|point| point.1).collect();
    let now = fewer(&now);
    p.fading_area(x0, &tops, (top, floor), accent().alpha(0.42), 0.08);
    p.stroke(&fewer(&line(|band| band.0)), 1.0 * u, faint().alpha(0.6));
    p.stroke(&now, 4.6 * u, accent().alpha(0.22));
    p.stroke(&now, 1.8 * u, accent());

    for (x, band) in nodes(bands.len()) {
        let center = (from + x * wide, y(bands[band].1));
        p.disc(center, 4.2 * u, accent());
        p.disc(center, 2.7 * u, hole);
    }
}

// ---- the stereo image ----------------------------------------------------

/// As a goniometer draws it: each frame a dot, the left channel
/// against the right, turned so that what both channels share goes up
/// and down and what tells them apart goes to the sides.  The newest
/// frames are the brightest.
fn scope(p: &mut Pixmap, meter: &Meter, u: f32) {
    let (w, h) = (p.w as f32, p.h as f32);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let radius = w.min(h) / 2.0 - 1.5 * u;

    // the dial: a circle, the axis of each channel and those of what
    // they share and what tells them apart
    p.stroke(&arc((cx, cy), radius, 0.0, std::f32::consts::TAU), 1.1 * u, faint().alpha(0.8));
    for i in 0..4 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let (dx, dy) = ((radius - 3.0 * u) * a.cos(), (radius - 3.0 * u) * a.sin());
        p.line((cx - dx, cy + dy), (cx + dx, cy - dy), 0.9 * u, faint().alpha(0.3));
    }
    let corner = radius * 0.80;
    p.text((cx - corner, cy - corner), 7.0 * u, "L", faint());
    p.text((cx + corner, cy - corner), 7.0 * u, "R", faint());

    // the oldest first, so that the newest are on top
    let count = meter.trail.len();
    for (i, (left, right)) in meter.trail.iter().enumerate().rev() {
        // half the sum goes up and half the difference to the right;
        // quiet music is drawn larger than it is, or it would be a dot
        let (mid, side) = ((left + right) / 2.0, (right - left) / 2.0);
        let far = mid.hypot(side);
        let gain = if far > 1e-6 { far.min(1.0).powf(0.6) / far } else { 0.0 };
        let at = (cx + side * gain * (radius - 3.0 * u), cy - mid * gain * (radius - 3.0 * u));
        p.disc(at, 1.25 * u, if i * 3 < count { accent() } else { accent().alpha(0.38) });
    }
}

// ---- a row of segments for each channel ----------------------------------

/// Lit up to the RMS level, on a scale of decibels, and one more at
/// the peak.  Green, then yellow near the top and red at the very end.
/// A segment for each cell, a row for each channel.
fn segments(p: &mut Pixmap, meter: &Meter, count: usize, cell_width: f32, cell_height: f32) {
    let u = unit(cell_height);
    // from 0 to 1 along the meter: -42 dB at the left end, 0 dB at the right
    let place = |db: f32| (count as f32 * (1.0 + db / 42.0).clamp(0.0, 1.0)).round() as usize;
    let (warn, crit) = (place(-14.0), place(-6.0));

    for ch in 0..2 {
        let (level, peak) = (meter.vu.level[ch], meter.vu.peak[ch]);
        let lit = if level <= vu::MIN_DB { 0 } else { place(level) };
        let held = (peak > vu::MIN_DB).then(|| place(peak).saturating_sub(1));
        let y = ch as f32 * cell_height + cell_height * 0.2;
        for i in 0..count {
            let colour = if i >= crit { red() } else if i >= warn { amber() } else { green() };
            let paint = if i < lit || held == Some(i) { colour } else { faint().alpha(0.3) };
            p.round_rect(i as f32 * cell_width + cell_width * 0.12, y, cell_width * 0.76, cell_height * 0.6, 1.3 * u, paint);
        }
    }
}

/// The meters as PNG files, to look at them without a terminal:
/// `cargo test meter_pictures -- --ignored` with `VENUS_PICTURES` set
/// to a directory.
#[cfg(test)]
mod tests {
    use super::*;

    /// A sixel which follows another in the same cells does not erase
    /// them first, the one before it does.
    #[test]
    fn a_later_sixel_does_not_erase() {
        let image = || Pixmap::new(20, 40).into_image();
        let first = Sixel::new(image(), Size::new(2, 2), false).unwrap().data;
        assert!(first.starts_with("\x1b[2X"), "{:?}", &first[..12]);

        let mut later = first.clone();
        unerased(&mut later);
        assert!(later.starts_with("\x1bP"));
        assert!(first.ends_with(&later));
        // and nothing else is lost when there is nothing to take away
        let mut again = later.clone();
        unerased(&mut again);
        assert_eq!(again, later);
    }

    fn playing() -> Meter {
        let mut meter = Meter::new_still();
        meter.needles = [0.62, 0.48];
        meter.vu = vu::Vu { level: [-9.0, -12.0], peak: [-0.5, -4.0] };
        meter.bands = (0..vu::BANDS)
            .map(|i| {
                let x = i as f32 / vu::BANDS as f32;
                let now = (0.75 - 0.5 * x + 0.18 * (x * 19.0).sin()).clamp(0.02, 1.0);
                (now + if i % 3 == 0 { 0.12 } else { 0.0 }, now)
            })
            .collect();
        meter.history = (0..400)
            .map(|i| {
                let t = i as f32 / 20.0;
                let rms = 0.16 + 0.1 * (t * 1.3).sin().abs() + 0.05 * (t * 5.1).sin();
                (rms * 1.9 + 0.05 * (t * 7.7).sin().abs(), rms)
            })
            .collect();
        meter.trail = (0..300)
            .map(|i| {
                let t = i as f32 / 9.0;
                (0.5 * t.sin() + 0.12 * (t * 3.7).sin(), 0.45 * (t + 0.5).sin() - 0.1 * (t * 2.9).cos())
            })
            .collect();
        meter
    }

    /// Every meter can be drawn at any size, also a silly one.
    #[test]
    fn any_size() {
        let meter = playing();
        for (w, h) in [(1, 1), (7, 3), (40, 400), (900, 40), (640, 200)] {
            let u = unit(h as f32 / 8.0);
            let mut p = Pixmap::new(w, h);
            dial(&mut p, (0.0, w as f32, h as f32), u, 0.5, "L", true, &Ink::on(false));
            crossed(&mut p, &meter, &Ink::on(true));
            history(&mut p, &meter, 5.0, u);
            spectrum(&mut p, &meter, false, 10.0, u);
            spectrum(&mut p, &meter, true, 10.0, u);
            curve(&mut p, &meter, u, Paint(12, 13, 16, 1.0));
            scope(&mut p, &meter, u);
            segments(&mut p, &meter, 30, w as f32 / 30.0, h as f32 / 2.0);
            assert_eq!(p.bytes().len(), w * h * 4);
        }
    }

    #[test]
    fn something_is_drawn() {
        let meter = playing();
        let mut p = Pixmap::new(600, 160);
        spectrum(&mut p, &meter, false, 10.0, 1.0);
        let lit = p.bytes().chunks(4).filter(|px| px[3] > 0).count();
        assert!(lit > 600 * 160 / 20, "{lit}");

        // a meter at rest: the curve lies on the floor, under its scales
        let line = [ACCENT.0, ACCENT.1, ACCENT.2];
        let accent = |p: &Pixmap, rows: usize| p.bytes().chunks(4).take(600 * rows).filter(|px| px[3] > 0 && px[..3] == line).count();
        let hole = Paint(12, 13, 16, 1.0);
        let mut still = Pixmap::new(600, 160);
        curve(&mut still, &Meter::new_still(), 1.0, hole);
        assert_eq!(accent(&still, 120), 0);
        assert!(accent(&still, 160) > 600);
        let mut moving = Pixmap::new(600, 160);
        curve(&mut moving, &meter, 1.0, hole);
        assert!(accent(&moving, 120) > 600);

        // and too small for the scales, nothing but the floor
        let mut small = Pixmap::new(600, 40);
        curve(&mut small, &Meter::new_still(), 1.0, hole);
        assert!(small.bytes().chunks(4).take(600 * 30).all(|px| px[3] == 0));
    }

    #[test]
    #[ignore]
    fn meter_pictures() {
        let Ok(dir) = std::env::var("VENUS_PICTURES") else {
            return;
        };
        let meter = playing();
        // cells of 10 x 20 pixels, and twice that
        for (scale, tag) in [(1.0f32, "1x"), (2.0, "2x")] {
            let (cw, ch) = (10.0 * scale, 20.0 * scale);
            let u = unit(ch);
            let (w, h) = ((60.0 * cw) as usize, (8.0 * ch) as usize);
            // on a dark and on a light terminal, or in a theme
            let themed = theme::for_pictures();
            let grounds: Vec<(&str, [u8; 3])> = match themed {
                Some((name, ground, _)) => vec![(name, ground)],
                None => vec![("dark", [24, 26, 32]), ("light", [244, 244, 240])],
            };
            let is_light = |shade: &str| themed.map_or(shade == "light", |(_, _, light)| light);
            let on = |p: &Pixmap, ground: [u8; 3], file: String| {
                let mut q = Pixmap::new(p.w, p.h);
                q.round_rect(0.0, 0.0, p.w as f32, p.h as f32, 0.0, Paint(ground[0], ground[1], ground[2], 1.0));
                q.paste(p);
                q.into_image().save(file).unwrap();
            };
            let save = |name: &str, mut p: Pixmap| {
                // on a dark and on a light terminal
                for (shade, ground) in grounds.iter().copied() {
                    on(&p, ground, format!("{dir}/{name}-{tag}-{shade}.png"));
                }
                // and as sixel shows it
                p.flatten([24, 26, 32]);
                p.into_image().save(format!("{dir}/{name}-{tag}-flat.png")).unwrap();
            };

            // the dials are drawn for the terminal they are on
            let c = (h as f32 / 72.0).min(w as f32 / 168.0);
            for (shade, ground) in grounds.iter().copied() {
                let ink = Ink::on(is_light(shade));
                let mut p = Pixmap::new((2.0 * 27.0 * cw + 2.0 * cw) as usize, h);
                for (i, name) in ["L", "R"].into_iter().enumerate() {
                    dial(&mut p, (i as f32 * 29.0 * cw, 27.0 * cw, h as f32), u, meter.needles[i], name, i == 0, &ink);
                }
                on(&p, ground, format!("{dir}/needles-{tag}-{shade}.png"));
                let mut flat = Pixmap::new(p.w, p.h);
                flat.paste(&p);
                flat.flatten(ground);
                on(&flat, ground, format!("{dir}/needles-{tag}-{shade}-sixel.png"));

                let mut p = Pixmap::new((168.0 * c) as usize, h);
                crossed(&mut p, &meter, &ink);
                on(&p, ground, format!("{dir}/crossed-{tag}-{shade}.png"));
            }

            let mut p = Pixmap::new(w, h);
            history(&mut p, &meter, cw / 2.0, u);
            save("history", p);
            let mut p = Pixmap::new(w, h);
            spectrum(&mut p, &meter, false, cw, u);
            save("spectrum", p);
            let mut p = Pixmap::new(w, h);
            spectrum(&mut p, &meter, true, cw, u);
            save("mirror", p);
            for (shade, ground) in grounds.iter().copied() {
                let hole = if is_light(shade) { Paint(255, 255, 255, 1.0) } else { Paint(ground[0] / 2, ground[1] / 2, ground[2] / 2, 1.0) };
                let mut p = Pixmap::new(w, h);
                curve(&mut p, &meter, u, hole);
                on(&p, ground, format!("{dir}/curve-{tag}-{shade}.png"));
                let mut p = Pixmap::new(w, 3 * ch as usize);
                curve(&mut p, &meter, u, hole);
                on(&p, ground, format!("{dir}/curve-small-{tag}-{shade}.png"));
            }
            let mut p = Pixmap::new(h, h);
            scope(&mut p, &meter, u);
            save("scope", p);
            let mut p = Pixmap::new((40.0 * cw) as usize, (2.0 * ch) as usize);
            segments(&mut p, &meter, 40, cw, ch);
            save("vu", p);
        }
    }
}
