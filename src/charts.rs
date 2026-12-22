//! The Stats tab: what was played and what is in the library, as
//! numbers and charts.
//!
//! Each chart is drawn with pixels where the terminal shows images
//! (kitty, sixel, iTerm2), like the meters, and with characters where
//! it does not.  The words and numbers around it are text in both
//! cases, so they look like the rest of venus.

use std::hash::{DefaultHasher, Hash, Hasher};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Wrap};

use crate::app::App;
use crate::gfx::{Paint, Pixmap};
use crate::meter_art::MeterArt;
use crate::stats::{Bucket, Library, Page, QUALITIES, Rank, SOURCES, Summary, fmt_axis, fmt_short, fmt_span, scale_top};
use crate::theme::{self, THEMES};
use crate::ui::{accent, bold, dim, fit, red, spinner, width};

/// The images of a page; each chart has its own.
const SLOTS: usize = 6;

/// How the charts are coloured.  One hue for amounts; for the parts
/// of a whole, a few which also differ for eyes that mix up red and
/// green, always in this order.
#[derive(Clone, Copy, Hash)]
struct Look {
    /// Is the background of the terminal light?
    light: bool,
    pixels: bool,
    /// Which of [`THEMES`]: one with colours of its own has them
    /// here too.
    theme: usize,
}

const SERIES_DARK: [(u8, u8, u8); 4] = [(0x33, 0x8c, 0xed), (0xe7, 0x66, 0x24), (0x00, 0xa8, 0x88), (0xd2, 0x8e, 0x05)];
const SERIES_LIGHT: [(u8, u8, u8); 4] = [(0x25, 0x7d, 0xe0), (0xf4, 0x72, 0x30), (0x00, 0xb8, 0x94), (0xf2, 0xa6, 0x00)];
/// Where pixels are not possible, the colours of the terminal.
const SERIES_TEXT: [Color; 4] = [Color::Blue, Color::Yellow, Color::Cyan, Color::Magenta];
/// What is unknown, and what is not there: no colour.
const GRAY: (u8, u8, u8) = (132, 140, 156);
/// The index of [`GRAY`] among the colours of the parts.
const NO_SERIES: usize = 4;

impl Look {
    fn rgb(self, series: usize) -> (u8, u8, u8) {
        let all = if self.light { &SERIES_LIGHT } else { &SERIES_DARK };
        THEMES[self.theme].series(series).unwrap_or_else(|| all.get(series).copied().unwrap_or(GRAY))
    }

    fn gray(self) -> (u8, u8, u8) {
        self.rgb(NO_SERIES)
    }

    fn paint(self, series: usize) -> Paint {
        let (r, g, b) = self.rgb(series);
        Paint(r, g, b, 1.0)
    }

    /// The colour of a mark made of text, e.g. in a legend.
    fn color(self, series: usize) -> Color {
        if self.pixels || THEMES[self.theme].series(series).is_some() {
            let (r, g, b) = self.rgb(series);
            Color::Rgb(r, g, b)
        } else {
            SERIES_TEXT.get(series).copied().unwrap_or(Color::DarkGray)
        }
    }

    /// Lines which only help to read: thin and faint.
    fn grid(self) -> Paint {
        let (r, g, b) = self.gray();
        Paint(r, g, b, 0.32)
    }

    /// More is lighter on a dark background and darker on a light
    /// one: one hue from next to the background to far from it.
    fn amount(self, t: f32) -> Paint {
        const DARK: [(f32, f32, f32); 3] = [(14.0, 61.0, 126.0), (51.0, 140.0, 237.0), (157.0, 200.0, 247.0)];
        const LIGHT: [(f32, f32, f32); 3] = [(182.0, 213.0, 248.0), (37.0, 125.0, 224.0), (14.0, 61.0, 126.0)];
        // with a theme: from its accent next to its background to
        // its accent next to its text
        let theme = &THEMES[self.theme];
        let own = theme.rgb(|p| p.accent).zip(theme.rgb(|p| p.ground)).zip(theme.rgb(|p| p.text)).map(|((accent, ground), text)| {
            let wide = |c: (u8, u8, u8)| (c.0 as f32, c.1 as f32, c.2 as f32);
            [wide(theme::mix(ground, accent, 0.3)), wide(accent), wide(theme::mix(accent, text, 0.6))]
        });
        let stops = own.as_ref().unwrap_or(if self.light { &LIGHT } else { &DARK });
        let t = t.clamp(0.0, 1.0) * 2.0;
        let (a, b, k) = if t < 1.0 { (stops[0], stops[1], t) } else { (stops[1], stops[2], t - 1.0) };
        let mix = |x: f32, y: f32| (x + (y - x) * k).round() as u8;
        Paint(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2), 1.0)
    }
}

/// Tells one picture from another, see [`MeterArt::still`].
fn key_of(what: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    hasher.finish()
}

/// The measure of the marks: 1 where a cell is 18 pixels tall.
fn unit(cell_height: f32) -> f32 {
    (cell_height / 18.0).max(0.6)
}

/// Text at this cell, cut where its room or the screen ends.
fn put(f: &mut Frame, x: u16, y: u16, room: u16, text: &str, style: Style) {
    let screen = f.area();
    if room == 0 || x >= screen.right() || y >= screen.bottom() {
        return;
    }
    f.buffer_mut().set_stringn(x, y, text, room.min(screen.right() - x) as usize, style);
}

/// Text which ends before this cell.
fn put_right(f: &mut Frame, end: u16, y: u16, room: u16, text: &str, style: Style) {
    let text = fit(text, room);
    put(f, end.saturating_sub(width(&text)), y, room, &text, style);
}

fn heading(f: &mut Frame, x: u16, y: u16, room: u16, title: &str, note: &str) {
    put(f, x, y, room, title, accent().add_modifier(Modifier::BOLD));
    let used = width(title) + 2;
    if !note.is_empty() && room > used {
        put(f, x + used, y, room - used, note, dim());
    }
}

// ---- columns over time ---------------------------------------------------

const AXIS: u16 = 7;
const EIGHTHS_UP: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];

/// One column for each day, week, month or year; the scale of time
/// on the left, what the columns are below.
fn columns(f: &mut Frame, area: Rect, art: &mut MeterArt, look: Look, buckets: &[Bucket]) {
    if area.width < AXIS + 8 || area.height < 3 || buckets.is_empty() {
        return;
    }
    let rows = area.height - 1;
    let room = area.width - AXIS;
    // the newest ones, if there are more than cells
    let buckets = &buckets[buckets.len().saturating_sub(room as usize)..];
    let n = buckets.len() as u16;
    let slot = (room / n).clamp(1, 9);
    let plot = Rect::new(area.x + AXIS, area.y, slot * n, rows);

    let most = buckets.iter().map(|b| b.secs).fold(0.0, f64::max);
    let (top, top_label) = scale_top(most.max(60.0));

    // the scale: its top in the middle of the first row, zero in the
    // middle of the last one, and half of it where a row is there
    put_right(f, plot.x - 1, plot.y, AXIS - 1, &top_label, dim());
    put_right(f, plot.x - 1, plot.y + rows - 1, AXIS - 1, "0", dim());
    let half_row = (rows % 2 == 1 && rows >= 5).then_some((rows - 1) / 2);
    if let Some(row) = half_row {
        put_right(f, plot.x - 1, plot.y + row, AXIS - 1, &fmt_axis(top / 2.0), dim());
    }

    let key = key_of((look, slot, buckets.iter().map(|b| b.secs.to_bits()).collect::<Vec<_>>()));
    let drawn = art.still(f, plot, key, |p, cw, ch| paint_columns(p, (cw, ch), look, (slot, rows), buckets, top));

    if !drawn {
        // as with pixels, not as wide as its place
        let bar = match slot {
            1 => 1,
            2 | 3 => slot - 1,
            _ => (slot - 2).min(4),
        };
        let inset = (slot - bar) / 2;
        // the top of the scale is half a row below the top, as above
        let full = (rows as f64 - 0.5) * 8.0;
        for (i, bucket) in buckets.iter().enumerate() {
            let eighths = if bucket.secs > 0.0 { ((bucket.secs / top) * full).round().max(1.0) as u16 } else { 0 };
            let x = plot.x + i as u16 * slot + inset;
            for row in 0..rows {
                let part = eighths.saturating_sub(row * 8).min(8);
                let (text, style) = match (part, row) {
                    (0, 0) => ("▁", dim()),
                    (0, _) => continue,
                    (part, _) => (EIGHTHS_UP[part as usize], accent()),
                };
                put(f, x, plot.bottom() - 1 - row, bar, &text.repeat(bar as usize), style);
            }
        }
    }

    // what the columns are: as many names as fit, the newest for sure
    let widest = buckets.iter().map(|b| width(&b.tick)).max().unwrap_or(1);
    let step = (widest + 1).div_ceil(slot).max(1);
    for (i, bucket) in buckets.iter().enumerate() {
        if (n as usize - 1 - i) % step as usize != 0 {
            continue;
        }
        let w = width(&bucket.tick);
        let center = plot.x + i as u16 * slot + slot / 2;
        let x = (center + 1).saturating_sub(w.div_ceil(2)).clamp(plot.x.saturating_sub(1), plot.right().saturating_sub(w).max(plot.x));
        put(f, x, plot.bottom(), w, &bucket.tick, dim());
    }
}

/// The columns with pixels: `cell` is the size of a cell on the
/// canvas, `grid` the cells of a column and the rows.
fn paint_columns(p: &mut Pixmap, cell: (f32, f32), look: Look, grid: (u16, u16), buckets: &[Bucket], top: f64) {
    let ((cw, ch), (slot, rows)) = (cell, grid);
    let u = unit(ch);
    let (high, foot) = (ch * 0.5, (rows as f32 - 0.5) * ch);
    let wide = p.w as f32;
    // thin lines which the columns stand on and are measured by
    for y in [high, (high + foot) / 2.0, foot] {
        p.round_rect(0.0, y - 0.5 * u, wide, u.max(1.0), 0.0, look.grid());
    }
    // never as wide as its place: the room between them is what
    // makes columns of them
    let each = slot as f32 * cw;
    let thick = (each * 0.62).clamp(2.0, 24.0 * u).min(each - 2.0 * u).max(1.5);
    for (i, bucket) in buckets.iter().enumerate() {
        if bucket.secs <= 0.0 {
            continue;
        }
        let tall = ((bucket.secs / top) as f32 * (foot - high)).max(1.5 * u);
        p.column(i as f32 * each + (each - thick) / 2.0, foot - tall, thick, tall, 4.0 * u, look.paint(0));
    }
}

// ---- the hours of the week -----------------------------------------------

const WEEKDAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const SHADES: [&str; 4] = ["░", "▒", "▓", "█"];

/// The room which [`heat`] needs: cells and rows.
fn heat_size(room: u16) -> (u16, u16) {
    let each = if room >= 4 + 48 { 2 } else { 1 };
    (4 + 24 * each, 8)
}

/// A square for each hour of each day of the week: the more music,
/// the further its colour is from the background.
fn heat(f: &mut Frame, area: Rect, art: &mut MeterArt, look: Look, hours: &[[f32; 24]; 7]) {
    let (wide, tall) = heat_size(area.width);
    if area.width < wide || area.height < tall - 1 {
        return;
    }
    let each = (wide - 4) / 24;
    let level = heat_level(hours);

    for (day, name) in WEEKDAYS.iter().enumerate() {
        put(f, area.x, area.y + day as u16, 3, name, dim());
    }
    let grid = Rect::new(area.x + 4, area.y, 24 * each, 7);

    let key = key_of((look, each, hours.iter().flatten().map(|s| s.to_bits()).collect::<Vec<_>>()));
    let drawn = art.still(f, grid, key, |p, cw, ch| paint_heat(p, (cw, ch), look, each, hours));

    if !drawn {
        for (day, row) in hours.iter().enumerate() {
            for (hour, secs) in row.iter().enumerate() {
                let t = level(*secs);
                let (text, style) = if t > 0.0 { (SHADES[((t * 4.0).ceil() as usize).clamp(1, 4) - 1], accent()) } else { ("·", dim()) };
                let text = if text == "·" { text.to_owned() } else { text.repeat(each as usize) };
                put(f, grid.x + hour as u16 * each, grid.y + day as u16, each, &text, style);
            }
        }
    }

    if area.height >= tall {
        for hour in [0u16, 6, 12, 18] {
            put(f, grid.x + hour * each, grid.bottom(), 2 * each + 1, &format!("{hour} h"), dim());
        }
    }
}

/// How much music an hour has, 0 to 1 of the one with the most; the
/// least there is can still be told from none.
fn heat_level(hours: &[[f32; 24]; 7]) -> impl Fn(f32) -> f32 {
    let most = hours.iter().flatten().copied().fold(0.0, f32::max);
    move |secs: f32| if most > 0.0 && secs > 0.0 { (secs / most).max(0.06) } else { 0.0 }
}

/// The squares with pixels; `each` is the cells of one.
fn paint_heat(p: &mut Pixmap, cell: (f32, f32), look: Look, each: u16, hours: &[[f32; 24]; 7]) {
    let (cw, ch) = cell;
    let u = unit(ch);
    let gap = u.max(1.0);
    let level = heat_level(hours);
    for (day, row) in hours.iter().enumerate() {
        for (hour, secs) in row.iter().enumerate() {
            let t = level(*secs);
            let paint = if t > 0.0 { look.amount(t) } else { look.grid().alpha(0.7) };
            let (x, y) = (hour as f32 * each as f32 * cw, day as f32 * ch);
            p.round_rect(x + gap, y + gap, each as f32 * cw - 2.0 * gap, ch - 2.0 * gap, 3.0 * u, paint);
        }
    }
}

/// The hour of the week with the most music: `Sat, 22 to 23 h`.
fn busiest_hour(hours: &[[f32; 24]; 7]) -> Option<String> {
    let (mut best, mut most) = (None, 0.0);
    for (day, row) in hours.iter().enumerate() {
        for (hour, secs) in row.iter().enumerate() {
            if *secs > most {
                (best, most) = (Some((day, hour)), *secs);
            }
        }
    }
    best.map(|(day, hour)| format!("most on {}, {hour} to {} h", WEEKDAYS[day], hour + 1))
}

// ---- a ranking -----------------------------------------------------------

const EIGHTHS_RIGHT: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];

/// What stands after the time of a line of a ranking.
#[derive(Clone, Copy, PartialEq)]
enum Count {
    /// How often it was played: `12×`.
    Times,
    /// How many songs it has.
    Songs,
}

/// A line for each: its name, a bar for its time on a scale which
/// all share, the time, and the number of plays or of songs.
fn ranking(f: &mut Frame, area: Rect, art: &mut MeterArt, look: Look, ranks: &[Rank], scroll: usize, numbered: bool, count: Count) {
    if area.width < 16 || area.height == 0 {
        return;
    }
    let most = ranks.iter().map(|r| r.secs).fold(0.0, f64::max);
    let scroll = scroll.min(ranks.len().saturating_sub(area.height as usize));
    let shown = &ranks[scroll..ranks.len().min(scroll + area.height as usize)];

    let number = if numbered { 3 } else { 0 };
    let (time, mut times) = (6u16, 6u16);
    let mut left = area.width - number - time - times;
    if left < 26 {
        // the name and the time matter most
        left += times;
        times = 0;
    }
    let label = if left >= 22 { (left * 58 / 100).clamp(14, 44) } else { left };
    let bar = left.saturating_sub(label + 2);
    let (x_label, x_bar) = (area.x + number, area.x + number + label + 1);

    for (i, rank) in shown.iter().enumerate() {
        let y = area.y + i as u16;
        if numbered {
            put_right(f, area.x + 2, y, 2, &(scroll + i + 1).to_string(), dim());
        }
        let name = fit(&rank.name, label);
        put(f, x_label, y, label, &name, Style::new());
        let used = width(&name) + 2;
        if !rank.detail.is_empty() && label > used + 3 {
            put(f, x_label + used, y, label - used, &fit(&rank.detail, label - used), dim());
        }
        put_right(f, area.right() - times, y, time, &fmt_short(rank.secs), Style::new());
        if times > 0 {
            let text = match count {
                Count::Times => format!("{}×", rank.plays),
                Count::Songs => rank.plays.to_string(),
            };
            put_right(f, area.right(), y, times - 1, &text, dim());
        }
    }

    if bar < 4 || most <= 0.0 {
        return;
    }
    let place = Rect::new(x_bar, area.y, bar, shown.len() as u16);
    let key = key_of((look, most.to_bits(), shown.iter().map(|r| r.secs.to_bits()).collect::<Vec<_>>()));
    let drawn = art.still(f, place, key, |p, _, ch| paint_ranking(p, ch, look, shown, most));
    if !drawn {
        for (i, rank) in shown.iter().enumerate() {
            let eighths = (((rank.secs / most) * bar as f64 * 8.0).round() as usize).max(1);
            let text = format!("{}{}", "█".repeat(eighths / 8), EIGHTHS_RIGHT[eighths % 8]);
            put(f, x_bar, area.y + i as u16, bar, &text, accent());
        }
    }
}

/// The bars of a ranking with pixels, one in each row of cells.
fn paint_ranking(p: &mut Pixmap, ch: f32, look: Look, shown: &[Rank], most: f64) {
    let u = unit(ch);
    // thin: the row is mostly air
    let thick = (ch * 0.42).clamp(3.0, 24.0 * u);
    let wide = p.w as f32 - u;
    for (i, rank) in shown.iter().enumerate() {
        let long = ((rank.secs / most) as f32 * wide).max(2.0 * u);
        p.bar(0.0, (i as f32 + 0.5) * ch - thick / 2.0, long, thick, 4.0 * u, look.paint(0));
    }
}

// ---- the parts of a whole ------------------------------------------------

/// One thin bar cut into the parts, and below it their names with
/// the share of each.  Returns the rows it has used.
fn share(f: &mut Frame, area: Rect, art: &mut MeterArt, look: Look, parts: &[(&str, f64, usize)]) -> u16 {
    let whole: f64 = parts.iter().map(|p| p.1).sum();
    if area.width < 12 || area.height < 2 || whole <= 0.0 {
        return 0;
    }
    let parts: Vec<(&str, f64, usize)> = parts.iter().filter(|p| p.1 > 0.0).copied().collect();
    let wide = area.width.min(64);
    let place = Rect::new(area.x, area.y, wide, 1);

    let key = key_of((look, parts.iter().map(|p| (p.1.to_bits(), p.2)).collect::<Vec<_>>()));
    let drawn = art.still(f, place, key, |p, _, ch| paint_share(p, ch, look, &parts, whole));
    if !drawn {
        // each part at least a cell; the largest pays for that
        let mut cells: Vec<u16> = parts.iter().map(|p| ((p.1 / whole) * wide as f64).round().max(1.0) as u16).collect();
        let over = cells.iter().sum::<u16>() as i32 - wide as i32;
        if let Some(largest) = cells.iter_mut().max() {
            *largest = (*largest as i32 - over).max(1) as u16;
        }
        let mut x = area.x;
        for ((_, _, series), cells) in parts.iter().zip(cells) {
            put(f, x, area.y, cells, &"━".repeat(cells as usize), Style::new().fg(look.color(*series)));
            x += cells;
        }
    }

    // the names; a line more where they do not fit side by side
    let (mut x, mut y) = (area.x, area.y + 1);
    for (name, amount, series) in &parts {
        let percent = format!("{:.0}%", (amount / whole * 100.0).max(1.0));
        let needs = 2 + width(name) + 1 + width(&percent) + 3;
        if x > area.x && x + needs > area.right() + 3 {
            (x, y) = (area.x, y + 1);
        }
        if y >= area.bottom() {
            break;
        }
        put(f, x, y, 2, "●", Style::new().fg(look.color(*series)));
        put(f, x + 2, y, width(name), name, Style::new());
        put(f, x + 2 + width(name) + 1, y, width(&percent), &percent, dim());
        x += needs;
    }
    y + 1 - area.y
}

/// The bar of the parts with pixels: a little room between them
/// tells them apart, not a line around each.
fn paint_share(p: &mut Pixmap, ch: f32, look: Look, parts: &[(&str, f64, usize)], whole: f64) {
    let u = unit(ch);
    let (thick, gap) = (8.0 * u, 2.0 * u);
    let room = p.w as f32 - gap * (parts.len() as f32 - 1.0);
    let mut x = 0.0;
    for (_, amount, series) in parts {
        let long = (*amount / whole) as f32 * room;
        p.round_rect(x, (ch - thick) / 2.0, long.max(u), thick, thick / 2.0, look.paint(*series));
        x += long + gap;
    }
}

// ---- the numbers at the top ----------------------------------------------

/// Each number with what it is above it and a remark below.
fn tiles(f: &mut Frame, area: Rect, tiles: &[(&str, String, String)]) {
    if tiles.is_empty() || area.height < 2 {
        return;
    }
    let fits = (area.width / 17).clamp(1, tiles.len() as u16);
    let each = (area.width / fits).min(26);
    for (i, (name, value, remark)) in tiles.iter().take(fits as usize).enumerate() {
        let x = area.x + i as u16 * each;
        put(f, x, area.y, each - 1, name, dim());
        put(f, x, area.y + 1, each - 1, value, bold());
        if area.height >= 3 {
            put(f, x, area.y + 2, each - 1, remark, dim());
        }
    }
}

// ---- the pages -----------------------------------------------------------

fn sources(s: &Summary) -> [(&'static str, f64, usize); 4] {
    [0, 1, 2, 3].map(|i| (SOURCES[i], s.sources[i], i))
}

/// The last one is what MPD could not tell: it gets no colour.
fn qualities(s: &Summary) -> [(&'static str, f64, usize); 4] {
    [0, 1, 2, 3].map(|i| (QUALITIES[i], s.quality[i], if i == 3 { NO_SERIES } else { i }))
}

fn overview(f: &mut Frame, area: Rect, arts: &mut [MeterArt], look: Look, s: &Summary) {
    let per_day = s.secs / s.days.max(1) as f64;
    let best = s.best_day.clone().unwrap_or_default();
    tiles(
        f,
        Rect::new(area.x, area.y, area.width, 3),
        &[
            ("Listened", fmt_span(s.secs), format!("{} a day", fmt_span(per_day))),
            ("Songs played", s.plays.to_string(), format!("{} skipped", s.skips)),
            ("Different songs", s.tracks.to_string(), format!("of {} artists", s.artists)),
            ("Albums", s.albums.to_string(), String::new()),
            ("Days with music", format!("{} of {}", s.active_days, s.days), format!("{} in a row", s.streak)),
            ("Most in a day", fmt_span(best.1), best.0),
        ],
    );

    // below: the hours of the week and where the music came from,
    // where there is room for them; the rest is for the calendar
    let (heat_wide, heat_tall) = heat_size(area.width);
    let below = if area.height >= 4 + 6 + 1 + heat_tall + 1 { heat_tall + 1 } else { 0 };
    let top = area.y + 4;
    let tall = area.bottom().saturating_sub(top + below + if below > 0 { 1 } else { 0 }).min(15);
    if tall >= 4 {
        heading(f, area.x, top, area.width, &format!("Listening by {}", s.unit), "");
        columns(f, Rect::new(area.x, top + 1, area.width, tall - 1), &mut arts[0], look, &s.timeline);
    }
    if below == 0 {
        return;
    }

    let y = area.bottom() - below;
    heading(f, area.x, y, heat_wide, "Hours of the week", &busiest_hour(&s.heat).unwrap_or_default());
    heat(f, Rect::new(area.x, y + 1, heat_wide, heat_tall), &mut arts[1], look, &s.heat);

    let x = area.x + heat_wide + 6;
    if area.right() > x + 24 {
        let room = area.right() - x;
        heading(f, x, y, room, "Where it came from", "");
        let used = share(f, Rect::new(x, y + 1, room, 3), &mut arts[2], look, &sources(s));
        let y = y + 1 + used.max(2) + 1;
        if y + 2 < area.bottom() {
            heading(f, x, y, room, "Quality", "as it was decoded");
            share(f, Rect::new(x, y + 1, room, area.bottom() - y - 1), &mut arts[3], look, &qualities(s));
        }
    }
}

fn top(f: &mut Frame, area: Rect, arts: &mut [MeterArt], look: Look, s: &Summary, scroll: usize) {
    let note = "by time · times played";
    let tall = area.height.saturating_sub(2);
    let mut list = |f: &mut Frame, at: usize, title: &str, ranks: &[Rank], place: Rect, note: &str| {
        heading(f, place.x, place.y, place.width, title, note);
        ranking(f, Rect::new(place.x, place.y + 2, place.width, place.height.saturating_sub(2)), &mut arts[at], look, ranks, scroll, true, Count::Times);
    };

    if area.width >= 3 * 46 + 8 {
        // side by side
        let each = (area.width - 8) / 3;
        list(f, 0, "Artists", &s.top_artists, Rect::new(area.x, area.y, each, area.height), note);
        list(f, 1, "Albums", &s.top_albums, Rect::new(area.x + each + 4, area.y, each, area.height), "");
        list(f, 2, "Songs", &s.top_tracks, Rect::new(area.x + 2 * (each + 4), area.y, each, area.height), "");
    } else if area.width >= 2 * 34 + 6 && tall >= 9 {
        // the songs, whose names are long, next to the other two
        let each = (area.width - 6) / 2;
        let half = (area.height - 1) / 2;
        list(f, 0, "Artists", &s.top_artists, Rect::new(area.x, area.y, each, half), note);
        list(f, 1, "Albums", &s.top_albums, Rect::new(area.x, area.y + half + 1, each, area.height - half - 1), "");
        list(f, 2, "Songs", &s.top_tracks, Rect::new(area.x + each + 6, area.y, area.right() - area.x - each - 6, area.height), "");
    } else {
        // one below the other
        let each = area.height / 3;
        list(f, 0, "Artists", &s.top_artists, Rect::new(area.x, area.y, area.width, each.saturating_sub(1)), note);
        list(f, 1, "Albums", &s.top_albums, Rect::new(area.x, area.y + each, area.width, each.saturating_sub(1)), "");
        list(f, 2, "Songs", &s.top_tracks, Rect::new(area.x, area.y + 2 * each, area.width, area.height - 2 * each), "");
    }
}

fn music(f: &mut Frame, area: Rect, arts: &mut [MeterArt], look: Look, s: &Summary, scroll: usize) {
    let left = if area.width >= 90 { area.width * 52 / 100 } else { area.width };
    let note = if s.no_genre > 0.0 { format!("by time · {} of music without a genre", fmt_short(s.no_genre)) } else { "by time · times played".to_owned() };
    heading(f, area.x, area.y, left, "Genres", &note);
    if s.genres.is_empty() {
        put(f, area.x, area.y + 2, left, "The songs which were played tell no genre.", dim());
    }
    ranking(f, Rect::new(area.x, area.y + 2, left, area.height.saturating_sub(2)), &mut arts[0], look, &s.genres, scroll, true, Count::Times);
    if left == area.width {
        return;
    }

    let x = area.x + left + 6;
    let room = area.right() - x;
    heading(f, x, area.y, room, "When the music is from", "");
    let rows = (s.decades.len() as u16).min(area.height.saturating_sub(2 + 9));
    ranking(f, Rect::new(x, area.y + 2, room, rows), &mut arts[1], look, &s.decades, 0, false, Count::Times);

    let mut y = area.y + 2 + rows + 1;
    if y + 3 <= area.bottom() {
        heading(f, x, y, room, "Where it came from", "");
        y += 1 + share(f, Rect::new(x, y + 1, room, (area.bottom() - y - 1).min(3)), &mut arts[2], look, &sources(s)).max(2) + 1;
    }
    if y + 3 <= area.bottom() {
        heading(f, x, y, room, "Quality", "as it was decoded");
        share(f, Rect::new(x, y + 1, room, area.bottom() - y - 1), &mut arts[3], look, &qualities(s));
    }
}

fn library(f: &mut Frame, area: Rect, arts: &mut [MeterArt], look: Look, library: &Library, scroll: usize) {
    let days = library.secs as f64 / 86400.0;
    tiles(
        f,
        Rect::new(area.x, area.y, area.width, 3),
        &[
            ("Songs", library.songs.to_string(), String::new()),
            ("Albums", library.albums.to_string(), String::new()),
            ("Artists", library.artists.to_string(), String::new()),
            ("Music", fmt_span(library.secs as f64), format!("{days:.1} days without a pause")),
        ],
    );

    let top = area.y + 4;
    let tall = area.bottom().saturating_sub(top + 2);
    let left = if area.width >= 90 { area.width * 52 / 100 } else { area.width };
    let without = |n: u64, what: &str| if n > 0 { format!("{n} songs have no {what}") } else { String::new() };
    heading(f, area.x, top, left, "Genres", &format!("by time · songs   {}", without(library.no_genre, "genre")));
    ranking(f, Rect::new(area.x, top + 2, left, tall), &mut arts[0], look, &library.genres, scroll, true, Count::Songs);
    if left < area.width {
        let x = area.x + left + 6;
        let room = area.right() - x;
        heading(f, x, top, room, "When the music is from", &without(library.no_year, "year"));
        ranking(f, Rect::new(x, top + 2, room, tall), &mut arts[1], look, &library.decades, 0, false, Count::Songs);
    }
}

/// A few lines of plain words in the middle of the page.
fn message(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let wide = area.width.min(86);
    let rect = Rect::new(area.x, area.y + 1, wide, area.height.saturating_sub(1));
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), rect);
}

pub fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    if area.width < 30 || area.height < 6 {
        return;
    }
    let area = Rect::new(area.x + 2, area.y, area.width - 4, area.height);
    let page = app.stats.page;

    // the pages, and at the right the time they are about
    let mut spans = Vec::new();
    for p in Page::ALL {
        let style = if p == page { Style::new().fg(theme::on_accent()).bg(theme::accent()).add_modifier(Modifier::BOLD) } else { Style::new() };
        spans.push(Span::styled(format!(" {} ", p.title()), style));
        spans.push(Span::raw("  "));
    }
    f.render_widget(Line::from(spans), Rect::new(area.x, area.y, area.width, 1));
    if page != Page::Library && app.caps.history {
        let state = if app.stats.loading && !app.stats.complete { format!("{} reading the history   ", spinner(app)) } else { String::new() };
        let text = format!("{state}[ {} ]", app.stats.period.title());
        put_right(f, area.right(), area.y, area.width / 2, &text, dim());
    }

    let body = Rect::new(area.x, area.y + 2, area.width, area.height - 2);

    // a picture for each chart, as the meter has one
    let mut arts = std::mem::take(&mut app.charts);
    while arts.len() < SLOTS {
        arts.push(app.art.another(arts.len() as u32));
    }
    for art in &mut arts {
        art.on = app.art.on;
    }
    let look = Look { light: app.art.light(), pixels: app.art.active(), theme: theme::index() };
    let scroll = app.stats.scroll;

    if page == Page::Library {
        match (&app.stats.library, &app.stats.library_error) {
            (Some(lib), _) => library(f, body, &mut arts, look, lib, scroll),
            (None, Some(error)) => message(f, body, vec![Line::styled(error.clone(), red())]),
            (None, None) => message(f, body, vec![Line::styled(format!("{} counting", spinner(app)), dim())]),
        }
    } else if !app.caps.history {
        message(
            f,
            body,
            vec![
                Line::raw("This MPD does not write down what it plays."),
                Line::raw(""),
                Line::styled("The MPD of prietus/mpd-streaming does, with this line in mpd.conf:", dim()),
                Line::raw(""),
                Line::raw("    history_file \"~/.local/state/mpd/history\""),
                Line::raw(""),
                Line::styled("From then on, what it plays is counted here.  What is in the library", dim()),
                Line::styled("is on the last page (←).", dim()),
            ],
        );
    } else if let Some(error) = app.stats.error.clone().filter(|_| app.stats.plays.is_empty()) {
        message(f, body, vec![Line::styled(error, red())]);
    } else if app.stats.plays.is_empty() {
        let text = if app.stats.complete { "Nothing has been played since MPD writes down what it plays.".to_owned() } else { format!("{} reading the history", spinner(app)) };
        message(f, body, vec![Line::styled(text, dim())]);
    } else {
        let summary = app.stats.summary();
        if summary.secs <= 0.0 {
            message(
                f,
                body,
                vec![Line::styled(format!("Nothing was played in the last {}.", app.stats.period.title()), dim()), Line::styled("[ and ] choose another time.", dim())],
            );
        } else {
            match page {
                Page::Overview => overview(f, body, &mut arts, look, &summary),
                Page::Top => top(f, body, &mut arts, look, &summary, scroll),
                _ => music(f, body, &mut arts, look, &summary, scroll),
            }
        }
    }

    app.charts = arts;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rank(name: &str, secs: f64) -> Rank {
        Rank { name: name.to_owned(), secs, plays: 3, ..Rank::default() }
    }

    /// Writes the charts as pictures, to look at them:
    /// `VENUS_PICTURES=/some/dir cargo test chart_pictures -- --ignored`.
    #[test]
    #[ignore]
    fn chart_pictures() {
        let Ok(dir) = std::env::var("VENUS_PICTURES") else {
            return;
        };
        let days: Vec<Bucket> = [0.4, 1.1, 0.0, 2.6, 1.9, 0.7, 3.4, 0.2, 0.0, 1.3, 2.2, 2.9, 0.9, 1.6, 4.4, 0.5, 1.0, 0.0, 2.0, 3.1, 1.2, 0.8, 2.4, 1.7, 0.3, 3.8, 2.1, 1.4, 0.6, 2.7]
            .into_iter()
            .map(|hours| Bucket { secs: hours * 3600.0, ..Bucket::default() })
            .collect();
        let mut hours = [[0.0f32; 24]; 7];
        for (day, row) in hours.iter_mut().enumerate() {
            for (hour, secs) in row.iter_mut().enumerate() {
                let evening = (-((hour as f32 - 20.0) / 3.5).powi(2)).exp();
                let morning = 0.35 * (-((hour as f32 - 9.0) / 2.0).powi(2)).exp();
                let v = (evening + morning) * (0.5 + 0.1 * day as f32) * (1.0 + 0.3 * ((day * 7 + hour * 3) % 5) as f32 / 4.0);
                *secs = if v < 0.06 { 0.0 } else { v * 3000.0 };
            }
        }
        let ranks: Vec<Rank> = [6.0, 2.8, 2.2, 2.0, 1.9, 1.6, 1.3, 1.2, 0.9, 0.5, 0.2, 0.02].into_iter().map(|h| rank("x", h * 3600.0)).collect();
        let parts = [("Tidal", 47.0, 0), ("Qobuz", 29.0, 1), ("Local files", 21.0, 2), ("Radio", 3.0, 3)];
        let quality = [("Better than CD", 43.0, 0), ("CD quality", 50.0, 1), ("Lossy", 3.0, 2), ("Unknown", 4.0, NO_SERIES)];

        for (scale, tag) in [(1.0f32, "1x"), (2.0, "2x")] {
            let (cw, ch) = (9.0 * scale, 18.0 * scale);
            // on a dark and on a light terminal, or in a theme
            let grounds = match theme::for_pictures() {
                Some(themed) => vec![themed],
                None => vec![("dark", [24u8, 26, 32], false), ("light", [244, 244, 240], true)],
            };
            for (shade, ground, light) in grounds {
                let look = Look { light, pixels: true, theme: theme::index() };
                let save = |name: &str, p: Pixmap| {
                    let mut q = Pixmap::new(p.w, p.h);
                    q.round_rect(0.0, 0.0, p.w as f32, p.h as f32, 0.0, Paint(ground[0], ground[1], ground[2], 1.0));
                    q.paste(&p);
                    q.into_image().save(format!("{dir}/{name}-{tag}-{shade}.png")).unwrap();
                };
                let canvas = |cols: f32, rows: f32| Pixmap::new((cols * cw) as usize, (rows * ch) as usize);

                let mut p = canvas(90.0, 9.0);
                paint_columns(&mut p, (cw, ch), look, (3, 9), &days, 6.0 * 3600.0);
                save("columns", p);

                let mut p = canvas(48.0, 7.0);
                paint_heat(&mut p, (cw, ch), look, 2, &hours);
                save("heat", p);

                let mut p = canvas(30.0, ranks.len() as f32);
                paint_ranking(&mut p, ch, look, &ranks, ranks[0].secs);
                save("ranking", p);

                let mut p = canvas(64.0, 1.0);
                paint_share(&mut p, ch, look, &parts, 100.0);
                save("share", p);
                let mut p = canvas(64.0, 1.0);
                paint_share(&mut p, ch, look, &quality, 100.0);
                save("quality", p);
            }
        }
    }

    #[test]
    fn colours() {
        let dark = Look { light: false, pixels: true, theme: 0 };
        let light = Look { light: true, pixels: true, theme: 0 };
        // more is further from the background
        let sum = |p: Paint| p.0 as u32 + p.1 as u32 + p.2 as u32;
        assert!(sum(dark.amount(0.1)) < sum(dark.amount(0.5)) && sum(dark.amount(0.5)) < sum(dark.amount(1.0)));
        assert!(sum(light.amount(0.1)) > sum(light.amount(0.5)) && sum(light.amount(0.5)) > sum(light.amount(1.0)));
        // what is unknown has no colour of the parts
        assert_eq!(dark.rgb(NO_SERIES), GRAY);
        assert_eq!(dark.color(0), Color::Rgb(0x33, 0x8c, 0xed));
        assert_eq!(Look { light: false, pixels: false, theme: 0 }.color(1), Color::Yellow);
        assert_eq!(Look { light: false, pixels: false, theme: 0 }.color(NO_SERIES), Color::DarkGray);
    }

    #[test]
    fn the_busiest_hour() {
        let mut hours = [[0.0f32; 24]; 7];
        assert_eq!(busiest_hour(&hours), None);
        hours[5][22] = 300.0;
        hours[0][8] = 200.0;
        assert_eq!(busiest_hour(&hours).as_deref(), Some("most on Sat, 22 to 23 h"));
        assert_eq!(heat_size(124), (52, 8));
        assert_eq!(heat_size(40), (28, 8));
    }
}
