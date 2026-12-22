//! The meters of the main screen, drawn with what any terminal has:
//! braille dots (2 x 4 to the cell) for lines and block characters for
//! bars.  Where the terminal shows images, [`crate::meter_art`] draws
//! them with pixels instead.
//!
//! The dial with a needle is that of mopytui; the other meters are
//! those of hasklets, which draws them with real lines.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::meter_art::MeterArt;
use crate::theme;
use crate::ui::{bold, dim};
use crate::vu::{self, Kind, Meter};

pub fn draw(f: &mut Frame, area: Rect, meter: &Meter, art: &mut MeterArt) {
    let (w, h) = (area.width as usize, area.height as usize);
    if h < 2 || w < 20 {
        return;
    }

    // a meter which does not fit gives way to the one which fits anywhere
    let fits = match meter.kind() {
        Kind::Needles => h >= 5 && w >= 2 * 24 + NEEDLES_GAP,
        Kind::Crossed => h >= 6 && w >= 44,
        Kind::History | Kind::Curve => h >= 3,
        Kind::Spectrum | Kind::Mirror => h >= 3 && w >= vu::BANDS,
        Kind::Scope => h >= 6,
        Kind::Segments => true,
    };
    let kind = if fits { meter.kind() } else { Kind::Segments };

    if meter.lacking() && kind != Kind::Segments {
        let what = if kind == Kind::Scope { "stereo image" } else { "spectrum" };
        let lines = [format!("No {what} comes from {}", meter.source.label()), "A newer mpdvu sends it".to_owned()];
        for (i, text) in lines.into_iter().enumerate() {
            f.render_widget(Line::styled(text, dim()).centered(), Rect::new(area.x, area.y + area.height / 2 - 1 + i as u16, area.width, 1));
        }
        return;
    }

    if crate::meter_art::draw(f, area, meter, kind, art) {
        return;
    }
    match kind {
        Kind::Needles => needles(f, area, meter),
        Kind::Crossed => crossed(f, area, meter),
        Kind::History => history(f, area, meter),
        Kind::Spectrum => spectrum(f, area, meter, false),
        Kind::Mirror => spectrum(f, area, meter, true),
        Kind::Curve => curve(f, area, meter),
        Kind::Scope => scope(f, area, meter),
        Kind::Segments => segments(f, area, meter),
    }
}

// ---- drawing in dots -----------------------------------------------------

/// What a dot is drawn with, lowest to highest priority: a cell has
/// one colour, that of the most important of its dots.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Ink {
    None,
    Dim,
    Soft,
    Red,
    Accent,
    Strong,
}

fn red() -> Style {
    Style::new().fg(theme::red()).add_modifier(Modifier::BOLD)
}

impl Ink {
    fn style(self) -> Style {
        match self {
            Ink::None | Ink::Dim => dim(),
            Ink::Soft => Style::new().fg(theme::accent()).add_modifier(Modifier::DIM),
            Ink::Red => red(),
            Ink::Accent => Style::new().fg(theme::accent()),
            Ink::Strong => bold(),
        }
    }
}

struct Canvas {
    w: usize,
    h: usize,
    dots: Vec<Ink>,
}

/// The cells of a drawing, by rows.
type Rows = Vec<Vec<(char, Style)>>;

impl Canvas {
    /// `w` x `h` cells.
    fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, dots: vec![Ink::None; w * 2 * h * 4] }
    }

    /// Its size in dots.
    fn size(&self) -> (f32, f32) {
        ((self.w * 2) as f32, (self.h * 4) as f32)
    }

    fn plot(&mut self, x: f32, y: f32, ink: Ink) {
        let (x, y) = (x.round(), y.round());
        if x >= 0.0 && y >= 0.0 && x < (self.w * 2) as f32 && y < (self.h * 4) as f32 {
            let dot = &mut self.dots[y as usize * self.w * 2 + x as usize];
            *dot = (*dot).max(ink);
        }
    }

    fn line(&mut self, from: (f32, f32), to: (f32, f32), ink: Ink) {
        let steps = ((to.0 - from.0).hypot(to.1 - from.1) * 2.0).ceil().max(1.0);
        for i in 0..=steps as usize {
            let t = i as f32 / steps;
            self.plot(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t, ink);
        }
    }

    /// A line two dots wide, so that it reads as a line and not as a
    /// row of specks.
    fn needle(&mut self, from: (f32, f32), to: (f32, f32), ink: Ink) {
        let length = (to.0 - from.0).hypot(to.1 - from.1).max(0.001);
        let across = ((to.1 - from.1) / length * 0.5, -(to.0 - from.0) / length * 0.5);
        self.line((from.0 - across.0, from.1 - across.1), (to.0 - across.0, to.1 - across.1), ink);
        self.line((from.0 + across.0, from.1 + across.1), (to.0 + across.0, to.1 + across.1), ink);
    }

    /// A curve through a value (0 to 1, up) for each column of dots
    /// from `x0` on, filled under it with a lighter texture if asked.
    /// Where the value is 0 there is nothing.
    fn trace(&mut self, x0: usize, values: &[f32], ink: Ink, fill: Option<Ink>) {
        let top = (self.h * 4 - 1) as f32;
        let mut before: Option<f32> = None;
        for (i, value) in values.iter().enumerate() {
            if *value <= 0.0 {
                before = None;
                continue;
            }
            let x = x0 + i;
            let y = (top - top * value.min(1.0)).round();
            if let Some(fill) = fill {
                for under in y as usize + 1..self.h * 4 {
                    if (x + under) % 2 == 0 {
                        self.plot(x as f32, under as f32, fill);
                    }
                }
            }
            // joined to the column before, however steep
            let from = before.map_or(y, |b| if b < y { b + 1.0 } else if b > y { b - 1.0 } else { y });
            for step in from.min(y) as usize..=from.max(y) as usize {
                self.plot(x as f32, step as f32, ink);
            }
            before = Some(y);
        }
    }

    fn rows(&self) -> Rows {
        /// The bit of a dot in a braille character.
        const BITS: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];

        (0..self.h)
            .map(|cy| {
                (0..self.w)
                    .map(|cx| {
                        let (mut bits, mut ink) = (0, Ink::None);
                        for (dy, row) in BITS.iter().enumerate() {
                            for (dx, bit) in row.iter().enumerate() {
                                let dot = self.dots[(cy * 4 + dy) * self.w * 2 + cx * 2 + dx];
                                if dot != Ink::None {
                                    bits |= bit;
                                    ink = ink.max(dot);
                                }
                            }
                        }
                        (if bits == 0 { ' ' } else { char::from_u32(0x2800 + bits).unwrap_or(' ') }, ink.style())
                    })
                    .collect()
            })
            .collect()
    }
}

/// Text goes on cells which the drawing left empty, so a needle sweeps
/// over it like over a printed face.
fn write(rows: &mut Rows, col: usize, row: usize, text: &str, style: Style) {
    for (k, c) in text.chars().enumerate() {
        if let Some(cell) = rows.get_mut(row).and_then(|r| r.get_mut(col + k)) {
            if cell.0 == ' ' {
                *cell = (c, style);
            }
        }
    }
}

/// Text with its middle on a column.
fn write_at(rows: &mut Rows, col: usize, row: usize, text: &str, style: Style) {
    let (w, len) = (rows.first().map_or(0, |r| r.len()), text.chars().count());
    write(rows, col.saturating_sub(len / 2).min(w.saturating_sub(len)), row, text, style);
}

fn show(f: &mut Frame, x: u16, y: u16, rows: Rows) {
    for (i, row) in rows.into_iter().enumerate() {
        let w = row.len() as u16;
        // cells of the same style go together
        let mut spans: Vec<Span> = Vec::new();
        let mut run: (String, Option<Style>) = (String::new(), None);
        for (c, style) in row {
            if run.1 != Some(style) && !run.0.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut run.0), run.1.unwrap_or_default()));
            }
            run.0.push(c);
            run.1 = Some(style);
        }
        spans.push(Span::styled(run.0, run.1.unwrap_or_default()));
        f.render_widget(Line::from(spans), Rect::new(x, y + i as u16, w, 1));
    }
}

/// A cell of the dial for a point in dots.
fn cell_of(point: (f32, f32), w: usize, h: usize) -> (usize, usize) {
    (((point.0 / 2.0).round().max(0.0) as usize).min(w.saturating_sub(1)), ((point.1 / 4.0).floor().max(0.0) as usize).min(h.saturating_sub(1)))
}

// ---- a dial with a needle for each channel -------------------------------

const NEEDLES_GAP: usize = 3;

/// The marks of a dial, in VU.
pub(crate) const VU_MARKS: [(f32, &str); 7] = [(-20.0, "20"), (-10.0, "10"), (-7.0, "7"), (-5.0, "5"), (-3.0, "3"), (0.0, "0"), (3.0, "3")];
pub(crate) const VU_MINOR_MARKS: [f32; 4] = [-2.0, -1.0, 1.0, 2.0];

/// A label of a dial: its cell, its text, and whether it is in the red
/// part.
type DialLabel = ((usize, usize), &'static str, bool);

/// One dial of `w` x `h` cells.  The needle pivots below the bottom
/// edge, so only its upper part shows, as on the face of a real meter.
fn dial(w: usize, h: usize, needle: f32) -> (Canvas, Vec<DialLabel>) {
    let mut canvas = Canvas::new(w, h);
    let (dw, dh) = canvas.size();
    let cx = (dw - 1.0) / 2.0;
    // the arc: its top two text rows down (labels, then tick marks), its
    // ends `sag` dots lower, as wide as fits without getting too flat
    let top = 9.0_f32;
    let sag = (dh * 0.30).max(3.0);
    let half = (dw / 2.0 - 7.0).min(dh * 2.2).max(8.0);
    let theta = (2.0 * (sag / half).atan()).clamp(0.30, 0.90);
    let radius = half / theta.sin();
    let pivot_y = top + radius;
    let angle = |frac: f32| -theta + 2.0 * theta * frac;
    let at = |frac: f32, r: f32| (cx + r * angle(frac).sin(), pivot_y - r * angle(frac).cos());

    // the scale: thin up to 0 VU, a thick red band from there to +3
    let zero = vu::deflection(0.0);
    let steps = (radius * 2.0 * theta * 2.0) as usize + 2;
    for i in 0..=steps {
        let frac = i as f32 / steps as f32;
        let (x, y) = at(frac, radius);
        if frac >= zero {
            canvas.plot(x, y, Ink::Red);
            let (x, y) = at(frac, radius - 1.0);
            canvas.plot(x, y, Ink::Red);
        } else {
            canvas.plot(x, y, Ink::Dim);
        }
    }
    for (mark, len) in VU_MARKS.iter().map(|(mark, _)| (*mark, 3.0)).chain(VU_MINOR_MARKS.iter().map(|mark| (*mark, 1.5))) {
        let frac = vu::deflection(mark);
        canvas.line(at(frac, radius), at(frac, radius + len), if mark >= 0.0 { Ink::Red } else { Ink::Dim });
    }

    // the needle: from the pivot to a little past the scale
    let frac = needle.clamp(-0.04, 1.04);
    canvas.needle(at(frac, 0.0), at(frac, radius + 2.0), Ink::Strong);

    let labels = VU_MARKS.iter().map(|&(mark, text)| (cell_of(at(vu::deflection(mark), radius + 7.0), w, h), text, mark >= 0.0)).collect();
    (canvas, labels)
}

fn needles(f: &mut Frame, area: Rect, meter: &Meter) {
    let h = area.height as usize;
    // as wide as the arc can use at this height, no wider
    let w = ((area.width as usize - NEEDLES_GAP) / 2).min((h as f32 * 4.0 * 2.2) as usize + 8);
    let x0 = area.x + (area.width - (2 * w + NEEDLES_GAP) as u16) / 2;

    for (ch, name) in ["L", "R"].into_iter().enumerate() {
        let (canvas, labels) = dial(w, h, meter.needles[ch]);
        let mut rows = canvas.rows();
        for ((col, row), text, hot) in labels {
            write_at(&mut rows, col, row, text, if hot { red() } else { dim() });
        }
        write(&mut rows, w / 2 - 1, h * 5 / 8, "VU", dim().add_modifier(Modifier::BOLD));
        write(&mut rows, 1, h - 1, name, bold());
        // the peak lamp lights when a sample gets within 1 dB of full scale
        write(&mut rows, w - 2, h - 1, "●", if meter.vu.peak[ch] >= -1.0 { red() } else { dim() });
        show(f, x0 + (ch * (w + NEEDLES_GAP)) as u16, area.y, rows);
    }
}

// ---- one dial where the two needles cross --------------------------------

pub(crate) const CROSSED_MARKS: [(f32, &str); 9] = [(-20.0, "20"), (-10.0, "10"), (-7.0, ""), (-5.0, "5"), (-3.0, ""), (0.0, "0"), (1.0, ""), (2.0, ""), (3.0, "3")];

/// The needle of the left channel turns on the right and lies to the
/// left, where its scale is, the one of the right the other way round,
/// and both stand up as it gets louder, so where they cross goes up
/// with the music.
fn crossed(f: &mut Frame, area: Rect, meter: &Meter) {
    // the dial of hasklets is 168 wide and 72 tall, in its own measure
    let unit = (area.height as f32 * 4.0 / 72.0).min(area.width as f32 * 2.0 / 168.0);
    let h = ((72.0 * unit / 4.0).round() as usize).clamp(1, area.height as usize);
    let w = ((168.0 * unit / 2.0).round() as usize).clamp(1, area.width as usize);
    let mut canvas = Canvas::new(w, h);
    let (dw, dh) = canvas.size();
    let cx = (dw - 1.0) / 2.0;
    // where the needles turn: under the dial, each to one side of the middle
    let (pivot_y, apart, radius) = (dh + 6.0 * unit, 62.0 * unit, 130.0 * unit);
    // how far a needle leans from upright: almost flat at rest
    let turn = |side: f32, at: f32| side * (1.396 - at * 0.384);
    let point = |side: f32, r: f32, at: f32| (cx - side * apart + r * turn(side, at).sin(), pivot_y - r * turn(side, at).cos());

    let zero = vu::deflection(0.0);
    let mut labels: Vec<DialLabel> = Vec::new();
    for side in [-1.0f32, 1.0] {
        let steps = (radius * 0.384 * 2.0) as usize + 2;
        for i in 0..=steps {
            let at = i as f32 / steps as f32;
            let (x, y) = point(side, radius, at);
            if at >= zero {
                canvas.plot(x, y, Ink::Red);
                let (x, y) = point(side, radius + 1.0, at);
                canvas.plot(x, y, Ink::Red);
            } else {
                canvas.plot(x, y, Ink::Dim);
            }
        }
        for (mark, text) in CROSSED_MARKS {
            let at = vu::deflection(mark);
            let len = if text.is_empty() { 2.0 } else { 3.5 };
            canvas.line(point(side, radius, at), point(side, radius + len, at), if mark >= 0.0 { Ink::Red } else { Ink::Dim });
            if !text.is_empty() {
                labels.push((cell_of(point(side, radius + len + 5.0, at), w, h), text, mark >= 0.0));
            }
        }
    }
    // the one of the right in the colour of the accent, to tell them apart
    for (ch, side, ink) in [(1, 1.0f32, Ink::Accent), (0, -1.0, Ink::Strong)] {
        let at = meter.needles[ch].clamp(0.0, 1.04);
        canvas.needle(point(side, 0.0, at), point(side, radius + 2.0, at), ink);
    }

    let mut rows = canvas.rows();
    for ((col, row), text, hot) in labels {
        write_at(&mut rows, col, row, text, if hot { red() } else { dim() });
    }
    write_at(&mut rows, w / 2, h / 6, "VU", dim().add_modifier(Modifier::BOLD));
    let lamp = |ch: usize| if meter.vu.peak[ch] >= -1.0 { red() } else { dim() };
    write(&mut rows, 0, h - 1, "L", bold());
    write(&mut rows, 2, h - 1, "●", lamp(0));
    write(&mut rows, w - 1, h - 1, "R", Style::new().fg(theme::accent()).add_modifier(Modifier::BOLD));
    write(&mut rows, w.saturating_sub(3), h - 1, "●", lamp(1));
    show(f, area.x + (area.width - w as u16) / 2, area.bottom() - h as u16, rows);
}

// ---- the loudness of the last seconds ------------------------------------

/// The newest at the right: the RMS level filled, on a scale of
/// decibels, and a line over it with the peaks.
fn history(f: &mut Frame, area: Rect, meter: &Meter) {
    let (w, h) = (area.width as usize, area.height as usize);
    let mut canvas = Canvas::new(w, h);
    let (dw, dh) = canvas.size();
    for x in 0..w * 2 {
        canvas.plot(x as f32, dh - 1.0, Ink::Dim);
    }

    // from 0 to 1 up the meter: -40 dB at the bottom, 0 dB at the top
    let up = |v: f32| if v <= 0.0 { 0.0 } else { (1.0 + 20.0 * v.log10() / 40.0).clamp(0.0, 1.0) };
    let shown = meter.history.len().min(w * 2);
    let points = meter.history.iter().skip(meter.history.len() - shown);
    let (peaks, levels): (Vec<f32>, Vec<f32>) = points.map(|(peak, rms)| (up(*peak), up(*rms))).unzip();
    let x0 = dw as usize - shown;
    canvas.trace(x0, &peaks, Ink::Dim, None);
    canvas.trace(x0, &levels, Ink::Accent, Some(Ink::Soft));
    show(f, area.x, area.y, canvas.rows());
}

// ---- the spectrum --------------------------------------------------------

/// The bands of the meter, flat ones until any comes.
pub(crate) fn bands(meter: &Meter) -> Vec<(f32, f32)> {
    if meter.bands.is_empty() { vec![(0.0, 0.0); vu::BANDS] } else { meter.bands.clone() }
}

/// Lifted a little: on the plain scale music sits low in the bars.
pub(crate) fn lift(v: f32) -> f32 {
    v.clamp(0.0, 1.0).powf(0.75)
}

/// A bar for each band, low notes on the left, with a mark where each
/// one was a moment ago; `mirrored`, they grow from the middle, up and
/// down.
fn spectrum(f: &mut Frame, area: Rect, meter: &Meter, mirrored: bool) {
    /// A cell filled from its bottom, in eighths.
    const FILLED: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

    let bands = bands(meter);
    let (w, h) = (area.width as usize, area.height as usize);
    let slot = (w / bands.len()).clamp(1, 4);
    let bar = if slot > 1 { slot - 1 } else { 1 };
    // rows of bar above the floor, or above the middle
    let tall = if mirrored { h / 2 } else { h };
    if tall == 0 {
        return;
    }

    let accent = Style::new().fg(theme::accent());
    // what is filled from the top of a cell is what is left of one
    // filled from the bottom, with the colours swapped
    let hanging = accent.add_modifier(Modifier::REVERSED);
    let eighths = |v: f32| ((tall * 8) as f32 * lift(v)).round().clamp(1.0, (tall * 8) as f32) as usize;
    let mut rows: Rows = vec![vec![(' ', Style::new()); slot * bands.len()]; if mirrored { tall * 2 } else { tall }];

    for (i, (held, now)) in bands.iter().enumerate() {
        let filled = eighths(*now);
        let mark = (*held > now + 0.03).then(|| eighths(*held).min(tall * 8 - 1));
        for row in 0..tall {
            let k = filled.saturating_sub(row * 8).min(8);
            // the third of the cell where the mark is
            let third = mark.filter(|at| at / 8 == row).map(|at| at % 8 * 3 / 8);
            let (above, below) = if k > 0 {
                ((FILLED[k], accent), if k == 8 { ('█', accent) } else { (FILLED[8 - k], hanging) })
            } else if let Some(third) = third {
                ((['▁', '─', '▔'][third], dim()), (['▔', '─', '▁'][third], dim()))
            } else {
                continue;
            };
            for x in i * slot..i * slot + bar {
                rows[tall - 1 - row][x] = above;
                if mirrored {
                    rows[tall + row][x] = below;
                }
            }
        }
    }

    let x = area.x + ((w - slot * bands.len() + slot - bar) / 2) as u16;
    show(f, x, area.y + (area.height - rows.len() as u16) / 2, rows);
}

// ---- the spectrum as a curve ---------------------------------------------

/// The frequencies which the curve has a line and a number for.
pub(crate) const CURVE_HZ: [(f32, &str); 8] =
    [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (5000.0, "5k"), (10000.0, "10k")];
/// And the levels, in dB.
pub(crate) const CURVE_DB: [f32; 4] = [-12.0, -24.0, -36.0, -48.0];
/// The bands (of [`vu::BANDS`]) which carry a node on the curve, like
/// those of a parametric equaliser: bass, low mids, mids, presence
/// and treble.
const NODES: [usize; 5] = [2, 8, 14, 20, 25];

/// Where a frequency is across the curve, 0 to 1.
pub(crate) fn across(hz: f32) -> f32 {
    (hz / vu::BANDS_HZ.0).ln() / (vu::BANDS_HZ.1 / vu::BANDS_HZ.0).ln()
}

/// Where a level in dB is up the curve, 0 to 1.
pub(crate) fn up(db: f32) -> f32 {
    (db - vu::BANDS_DB.0) / (vu::BANDS_DB.1 - vu::BANDS_DB.0)
}

/// The nodes of the curve: where each one is across it, and its band.
pub(crate) fn nodes(bands: usize) -> impl Iterator<Item = (f32, usize)> {
    NODES.into_iter().filter(move |_| bands > 0).map(move |node| {
        let band = (node * bands / vu::BANDS).min(bands - 1);
        ((band as f32 + 0.5) / bands as f32, band)
    })
}

/// A line which bends through the values (0 to 1, each one in the
/// middle of its share of the width): where it is in each of these
/// columns.  It stays between 0 and 1 without a kink: what bends it
/// is held there, not the line.
pub(crate) fn bend(values: &[f32], columns: usize) -> Vec<f32> {
    let n = values.len() as isize;
    if n == 0 {
        return vec![0.0; columns];
    }
    // the points: one for each value, and one more at each edge
    let point = |k: isize| values[(k - 1).clamp(0, n - 1) as usize].clamp(0.0, 1.0);
    let place = |k: isize| (k as f32 - 0.5).clamp(0.0, n as f32);
    (0..columns)
        .map(|column| {
            let x = (column as f32 + 0.5) / columns as f32 * n as f32;
            let k = ((x + 0.5).floor() as isize).clamp(0, n);
            let t = ((x - place(k)) / (place(k + 1) - place(k))).clamp(0.0, 1.0);
            let (a, b, c, d) = (point(k - 1), point(k), point(k + 1), point(k + 2));
            let (pull, push) = ((b + (c - a) / 6.0).clamp(0.0, 1.0), (c - (d - b) / 6.0).clamp(0.0, 1.0));
            let s = 1.0 - t;
            s * s * s * b + 3.0 * s * s * t * pull + 3.0 * s * t * t * push + t * t * t * c
        })
        .collect()
}

/// The spectrum as the curve of an equaliser: a line through the
/// bands, filled under it, a thin line where it was a moment ago, and
/// nodes which ride on it.  Where there is room, the frequencies under
/// it and the decibels at its left.
fn curve(f: &mut Frame, area: Rect, meter: &Meter) {
    let bands = bands(meter);
    let (w, h) = (area.width as usize, area.height as usize);
    let labelled = h >= 5 && w >= 50;
    let (left, bottom) = if labelled { (4, 1) } else { (0, 0) };
    let (pw, ph) = (w - left, h - bottom);
    let mut canvas = Canvas::new(pw, ph);
    let (dw, dh) = canvas.size();

    // never under the floor: a meter at rest is a line there
    let through = |pick: fn(&(f32, f32)) -> f32| -> Vec<f32> {
        let values: Vec<f32> = bands.iter().map(pick).collect();
        bend(&values, dw as usize).into_iter().map(|v| v.max(1.0 / dh)).collect()
    };
    canvas.trace(0, &through(|band| band.0), Ink::Dim, None);
    canvas.trace(0, &through(|band| band.1), Ink::Accent, Some(Ink::Soft));
    let mut rows = canvas.rows();
    for (x, band) in nodes(bands.len()) {
        let row = (((1.0 - bands[band].1.clamp(0.0, 1.0)) * (dh - 1.0)) / 4.0) as usize;
        rows[row.min(ph - 1)][((x * pw as f32) as usize).min(pw - 1)] = ('●', Style::new().fg(theme::accent()).add_modifier(Modifier::BOLD));
    }
    show(f, area.x + left as u16, area.y, rows);

    if labelled {
        for db in CURVE_DB {
            let row = ((1.0 - up(db)) * ph as f32) as u16;
            f.render_widget(Line::styled(format!("{db:>3.0}"), dim()), Rect::new(area.x, area.y + row, 3, 1));
        }
        let mut names = vec![' '; w];
        for (hz, name) in CURVE_HZ {
            let from = (left + (across(hz) * pw as f32) as usize).saturating_sub(name.len() / 2).min(w - name.len());
            for (i, c) in name.chars().enumerate() {
                names[from + i] = c;
            }
        }
        f.render_widget(Line::styled(names.into_iter().collect::<String>(), dim()), Rect::new(area.x, area.y + ph as u16, area.width, 1));
    }
}

// ---- the stereo image ----------------------------------------------------

/// As a goniometer draws it, in the middle: each frame a dot, the left
/// channel against the right, turned so that what both channels share
/// goes up and down and what tells them apart goes to the sides.  A
/// voice in the middle is a vertical line, a wide mix a cloud, and a
/// line lying down is a channel upside down.  The newest frames are
/// the brightest.
///
/// At its left, how alike the channels are, from -1 to 1: below 0, on
/// the red half, they cancel each other when summed to mono.  At its
/// right, the balance: which channel is louder and by how much.
fn scope(f: &mut Frame, area: Rect, meter: &Meter) {
    let (w, h) = (area.width as usize, area.height as usize);
    // as many dots wide as tall: a cell is twice as tall as wide
    let rows_tall = h.min(w / 2);
    let wide = rows_tall * 2;
    let mut canvas = Canvas::new(wide, rows_tall);
    let (dw, dh) = canvas.size();
    let (cx, cy) = ((dw - 1.0) / 2.0, (dh - 1.0) / 2.0);
    let radius = dh / 2.0 - 1.0;

    // the dial: a circle, the axis of each channel and those of what
    // they share and what tells them apart
    let steps = (radius * 9.0) as usize;
    for i in 0..steps {
        let a = i as f32 / steps as f32 * std::f32::consts::TAU;
        canvas.plot(cx + radius * a.cos(), cy + radius * a.sin(), Ink::Dim);
    }
    for i in 0..4 {
        let a = i as f32 * std::f32::consts::FRAC_PI_4;
        let mut r = -radius + 3.0;
        while r <= radius - 3.0 {
            canvas.plot(cx + r * a.cos(), cy - r * a.sin(), Ink::Dim);
            r += 3.0;
        }
    }

    // the oldest first, so that the newest are on top
    let count = meter.trail.len();
    for (i, (left, right)) in meter.trail.iter().enumerate().rev() {
        // half the sum goes up and half the difference to the right;
        // quiet music is drawn larger than it is, or it would be a dot
        let (mid, side) = ((left + right) / 2.0, (right - left) / 2.0);
        let far = mid.hypot(side);
        let gain = if far > 1e-6 { far.min(1.0).powf(0.6) / far } else { 0.0 };
        canvas.plot(cx + side * gain * (radius - 2.0), cy - mid * gain * (radius - 2.0), if i * 3 < count { Ink::Accent } else { Ink::Soft });
    }

    let mut rows = canvas.rows();
    let corner = cell_of((cx - radius * 0.86, cy - radius * 0.86), wide, rows_tall);
    write(&mut rows, corner.0, corner.1, "L", dim());
    write(&mut rows, wide - 1 - corner.0, corner.1, "R", dim());
    let x = area.x + ((w - wide) / 2) as u16;
    show(f, x, area.y + ((h - rows_tall) / 2) as u16, rows);
    scope_gauges(f, area, x, wide as u16, meter);
}

/// What is at the sides of the stereo image, which is `wide` cells
/// from `x`, where there is room for it.
pub(crate) fn scope_gauges(f: &mut Frame, area: Rect, x: u16, wide: u16, meter: &Meter) {
    let room = ((area.width - wide) / 2).saturating_sub(3).min(26);
    if room < 13 {
        return;
    }
    let playing = !meter.trail.is_empty();
    let alike = if playing { format!("{:+.2}", meter.alike) } else { "–".to_owned() };
    let louder = match meter.balance {
        _ if !playing => "–".to_owned(),
        b if b.abs() < 0.05 => "0.0 dB".to_owned(),
        b => format!("{} {:.1} dB", if b < 0.0 { "L" } else { "R" }, b.abs()),
    };
    gauge(f, Rect::new(x - 3 - room, area.y, room, area.height), "CORRELATION", &alike, ("-1", "+1"), meter.alike, true, playing);
    gauge(f, Rect::new(x + wide + 3, area.y, room, area.height), "BALANCE", &louder, ("L", "R"), meter.balance / 6.0, false, playing);
}

/// A name, a number and a line with a mark on it, from -1 at the left
/// to 1 at the right, with what its two ends mean under them.
#[allow(clippy::too_many_arguments)]
fn gauge(f: &mut Frame, area: Rect, name: &str, value: &str, ends: (&str, &str), at: f32, halves: bool, playing: bool) {
    let run = (area.width as i32 - 1) / 2;
    let middle = area.y + area.height / 2;
    let row = |up: i32| Rect::new(area.x, (middle as i32 + up) as u16, area.width, 1);

    f.render_widget(Line::styled(name.to_owned(), dim()).centered(), row(-2));
    f.render_widget(Line::styled(value.to_owned(), Style::new().fg(theme::accent()).add_modifier(Modifier::BOLD)).centered(), row(-1));

    let mark = (at.clamp(-1.0, 1.0) * run as f32).round() as i32;
    let line: Vec<Span> = (-run..=run)
        .map(|i| match i {
            _ if playing && i == mark => Span::styled("●", Style::new().fg(theme::accent())),
            0 => Span::styled("┼", dim()),
            // the half where the channels work against each other
            _ if halves && i < 0 => Span::styled("─", Style::new().fg(theme::red())),
            _ => Span::styled("─", dim()),
        })
        .collect();
    f.render_widget(Line::from(line).centered(), row(1));

    let gap = (2 * run + 1 - ends.0.len() as i32 - ends.1.len() as i32).max(1) as usize;
    f.render_widget(Line::styled(format!("{}{}{}", ends.0, " ".repeat(gap), ends.1), dim()).centered(), row(2));
}

// ---- a row of segments for each channel ----------------------------------

/// Lit up to the RMS level, on a scale of decibels, and one more at
/// the peak.  Green, then yellow near the top and red at the very end.
/// The cells for the level in dB after the segments.
const NUMBER: usize = 8;

/// The name of each channel and its level, with room between them
/// for the segments: where they go, a row for each channel, and how
/// many of them.  Nothing, if they do not fit.
pub(crate) fn segments_text(f: &mut Frame, area: Rect, meter: &Meter) -> Option<(Rect, usize)> {
    let count = (area.width as usize).saturating_sub(2 + NUMBER).min(60);
    if count < 8 || area.height < 2 {
        return None;
    }
    let x = area.x + (area.width - (2 + count + NUMBER) as u16) / 2;
    let y = area.y + (area.height - 2) / 2;
    for (ch, name) in ["L", "R"].into_iter().enumerate() {
        let level = meter.vu.level[ch];
        f.render_widget(Line::styled(name, bold()), Rect::new(x, y + ch as u16, 1, 1));
        if level > vu::MIN_DB {
            f.render_widget(Line::styled(format!(" {level:>4.0} dB"), dim()), Rect::new(x + 2 + count as u16, y + ch as u16, NUMBER as u16, 1));
        }
    }
    Some((Rect::new(x + 2, y, count as u16, 2), count))
}

fn segments(f: &mut Frame, area: Rect, meter: &Meter) {
    let count = (area.width as usize).saturating_sub(2 + NUMBER).min(60);
    if count < 8 || area.height < 2 {
        return;
    }

    // from 0 to 1 along the meter: -42 dB at the left end, 0 dB at the right
    let place = |db: f32| (count as f32 * (1.0 + db / 42.0).clamp(0.0, 1.0)).round() as usize;
    let (warn, crit) = (place(-14.0), place(-6.0));
    let x = area.x + (area.width - (2 + count + NUMBER) as u16) / 2;
    let y = area.y + (area.height - 2) / 2;

    for (ch, name) in ["L", "R"].into_iter().enumerate() {
        let (level, peak) = (meter.vu.level[ch], meter.vu.peak[ch]);
        let lit = if level <= vu::MIN_DB { 0 } else { place(level) };
        let held = (peak > vu::MIN_DB).then(|| place(peak).saturating_sub(1));
        let mut line = vec![Span::styled(format!("{name} "), bold())];
        line.extend((0..count).map(|i| {
            let colour = if i >= crit { theme::red() } else if i >= warn { theme::yellow() } else { theme::green() };
            Span::styled("▮", if i < lit || held == Some(i) { Style::new().fg(colour) } else { dim() })
        }));
        if level > vu::MIN_DB {
            line.push(Span::styled(format!(" {level:>4.0} dB"), dim()));
        }
        f.render_widget(Line::from(line), Rect::new(x, y + ch as u16, area.width - (x - area.x), 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scales_of_the_curve() {
        assert!(across(45.0).abs() < 1e-6 && (across(16000.0) - 1.0).abs() < 1e-6);
        assert!(across(100.0) < across(1000.0) && (across(1000.0) - 0.528).abs() < 0.01);
        assert_eq!((up(-54.0), up(-30.0), up(-6.0)), (0.0, 0.5, 1.0));
        // a node for each of its five bands, also with other bands than ours
        assert_eq!(nodes(vu::BANDS).map(|(_, band)| band).collect::<Vec<_>>(), NODES);
        assert_eq!(nodes(0).count(), 0);
        assert!(nodes(3).all(|(x, band)| band < 3 && x > 0.0 && x < 1.0));
    }

    #[test]
    fn a_line_which_bends() {
        // through each value, in the middle of its share of the width
        let values = [0.0, 1.0, 0.0, 0.0, 0.3, 0.9, 1.0, 0.0];
        let line = bend(&values, 800);
        assert_eq!(line.len(), 800);
        for (i, value) in values.iter().enumerate() {
            assert!((line[i * 100 + 50] - value).abs() < 0.02, "{i}: {}", line[i * 100 + 50]);
        }
        // never out of the meter, however sharp the turn
        assert!(line.iter().all(|v| (0.0..=1.0).contains(v)));
        // flat where the values are
        assert!(bend(&[0.4; 5], 50).iter().all(|v| (v - 0.4).abs() < 1e-5));
        assert!(bend(&[0.7], 9).iter().all(|v| (v - 0.7).abs() < 1e-5));
        assert_eq!(bend(&[], 3), [0.0; 3]);
        assert!(bend(&[0.5, 0.2], 0).is_empty());
    }
}
