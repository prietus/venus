//! Drawing.

use std::sync::Arc;

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Widget, Wrap};
use ratatui_image::Image;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Confirm, Found, Input, Mode, ServerRow, Tab, View};
use crate::theme;
use crate::model::{Entry, Node, PlayState, Query, Scope, Service, Song, Source, Status, fmt_audio, fmt_long, fmt_time};

pub(crate) fn dim() -> Style {
    Style::new().fg(theme::faint())
}

pub(crate) fn bold() -> Style {
    Style::new().add_modifier(Modifier::BOLD)
}

pub(crate) fn accent() -> Style {
    Style::new().fg(theme::accent())
}

pub(crate) fn red() -> Style {
    Style::new().fg(theme::red())
}

pub(crate) fn width(s: &str) -> u16 {
    s.width() as u16
}

/// Shortens a text to this number of cells.
pub(crate) fn fit(s: &str, max: u16) -> String {
    if width(s) <= max {
        return s.to_owned();
    }

    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0) as u16;
        if used + w + 1 > max {
            break;
        }
        out.push(c);
        used += w;
    }
    out.push('…');
    out
}

pub(crate) fn spinner(app: &App) -> &'static str {
    const FRAMES: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    FRAMES[(app.ticks / 4) as usize % FRAMES.len()]
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    crate::meter_art::next_screen();
    // a theme has a background of its own, and its colour for text
    if let Some(base) = theme::current().base() {
        f.buffer_mut().set_style(area, base);
    }
    let large = area.width >= 84 && area.height >= 17;
    // these two show what is playing themselves
    let own_player = large && matches!(app.tab, Tab::Queue | Tab::Lyrics);

    let [head, _, body, _, bar, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(if own_player { 0 } else { 3 }),
        Constraint::Length(1),
    ])
    .areas(area);

    tabs(f, head, app);
    match app.tab {
        Tab::Queue | Tab::Lyrics if own_player => playing(f, body, app),
        Tab::Lyrics => {
            let status = app.status.clone();
            lyrics(f, body, app, status.as_ref());
        }
        Tab::Info => info(f, body, app),
        Tab::Server => server(f, body, app),
        Tab::Stats => crate::charts::draw(f, body, app),
        _ => browse(f, body, app),
    }
    if !own_player {
        now_playing(f, bar, app);
    }
    footer(f, foot, app);

    match &app.mode {
        Mode::Help => help(f, app),
        Mode::Pick { uris, sel } => pick(f, app, uris.len(), *sel),
        Mode::Form { query, field } => form(f, query, *field, &app.scopes()),
        _ => {}
    }

    app.end_frame();
}

fn tabs(f: &mut Frame, area: Rect, app: &App) {
    let right = if app.online {
        let mut spans = Vec::new();
        if app.status.as_ref().is_some_and(|s| s.updating) {
            spans.push(Span::styled("updating  ", dim()));
        }
        spans.push(Span::styled("● ", Style::new().fg(theme::green())));
        spans.push(Span::raw(app.label.clone()));
        Line::from(spans)
    } else {
        Line::from(vec![Span::styled("○ ", red()), Span::styled(format!("{} is not reachable", app.label), red())])
    };
    let right_width = right.width() as u16;
    let room = area.width.saturating_sub(right_width + 3);

    // all names if they fit, else only the one of this tab
    let tabs = app.tabs();
    let full: u16 = tabs.iter().map(|t| width(t.title()) + 4).sum();
    let mut spans = vec![Span::raw(" ")];
    for tab in tabs {
        let active = tab == app.tab;
        // with Tidal and Qobuz there are more tabs than keys
        let key = app.tab_key(tab).unwrap_or('·');
        let missing = tab.service().is_some_and(|s| !app.has_library(s) && !app.looking_for(s));
        if active {
            spans.push(Span::styled(format!(" {key} {} ", tab.title()), Style::new().fg(theme::on_accent()).bg(theme::accent()).add_modifier(Modifier::BOLD)));
        } else if full <= room {
            spans.push(Span::styled(format!(" {key} "), accent()));
            spans.push(Span::styled(format!("{} ", tab.title()), if missing { dim() } else { Style::new() }));
        } else {
            spans.push(Span::styled(format!(" {key} "), dim()));
        }
    }

    f.render_widget(Line::from(spans), Rect::new(area.x, area.y, room.min(area.width), 1));
    let x = area.right().saturating_sub(right_width + 1);
    f.render_widget(right, Rect::new(x, area.y, right_width.min(area.width), 1));
}

// ---- lists -------------------------------------------------------------------

/// A tab which shows a list and, next to it, what the cursor is on.
fn browse(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(node) = app.node().cloned() else {
        // the tab of a service whose library is not among the directories
        let service = app.tab.service().unwrap_or(Service::Tidal);
        let name = service.name();
        let text = if app.looking_for(service) || !app.online {
            format!("{} looking for the {name} library", spinner(app))
        } else {
            let lower = name.to_lowercase();
            format!(
                "MPD plays {name}, but shows no {name} library: its database needs \"{lower}_directory\".  See contrib/{lower} in prietus/mpd-streaming."
            )
        };
        f.render_widget(Line::styled(text, dim()), Rect::new(area.x + 2, area.y, area.width.saturating_sub(2), 1));
        return;
    };

    crumbs(f, Rect::new(area.x, area.y, area.width, 1), app, &node);
    if area.height < 4 {
        return;
    }
    let area = Rect::new(area.x, area.y + 2, area.width, area.height - 2);

    // the queue is a table; it needs the room
    let w = area.width;
    let list_w = if node == Node::Queue || w < 60 { w } else { w * 45 / 100 };
    let rect = Rect::new(area.x + 1, area.y, list_w.saturating_sub(2), area.height);
    column(f.buffer_mut(), rect, app, &node, true);

    let x = area.x + list_w + 1;
    if x + 12 < area.right() {
        preview(f, Rect::new(x, area.y, area.right() - x - 1, area.height), app);
    }
}

/// Where the list is, and how much of it is shown.
fn crumbs(f: &mut Frame, area: Rect, app: &App, node: &Node) {
    let entries = app.entries(node);
    let count = entries.as_ref().map_or(0, |e| e.iter().filter(|e| !e.is_header()).count());
    let mut right = Vec::new();
    if let Some(text) = app.filter_of(node) {
        right.push(Span::styled(format!("filter: {text}   "), accent()));
    }
    if entries.is_some() {
        right.push(Span::styled(count.to_string(), dim()));
    }
    let right = Line::from(right);
    let right_width = right.width() as u16;

    // shortened from the left if it does not fit
    let room = area.width.saturating_sub(right_width + 5);
    let mut names: Vec<String> = app.path().iter().map(|n| app.label_of(n)).collect();
    let mut cut = false;
    while names.len() > 2 && names.iter().map(|n| width(n) + 3).sum::<u16>() > room {
        names.remove(1);
        cut = true;
    }

    let mut spans = vec![Span::raw("  ")];
    let last = names.len().saturating_sub(1);
    for (i, name) in names.iter().enumerate() {
        let style = if i == last { bold() } else { dim() };
        spans.push(Span::styled(fit(name, room.max(8)), style));
        if i != last {
            spans.push(Span::styled(if i == 0 && cut { " › … › " } else { " › " }, dim()));
        }
    }
    if app.is_favorite_node(node) {
        spans.push(Span::styled(" ♥", Style::new().fg(theme::heart())));
    }

    f.render_widget(Line::from(spans), Rect::new(area.x, area.y, room.min(area.width), 1));
    let x = area.right().saturating_sub(right_width + 1);
    f.render_widget(right, Rect::new(x, area.y, right_width.min(area.width), 1));
}

/// `cursor`: is this the list which the keys move in?
fn column(buf: &mut Buffer, area: Rect, app: &App, node: &Node, cursor: bool) {
    match app.view(node) {
        View::Ready(entries) if entries.is_empty() => {
            let text = match node {
                _ if app.filter_of(node).is_some() => "Nothing matches the filter",
                Node::Queue => "The queue is empty",
                Node::Searches => "Press / to search, or ctrl-f for a search by artist, album, title…",
                Node::Search(_) => "Nothing found",
                Node::Playlists => "There are no playlists",
                _ => "Empty",
            };
            buf.set_stringn(area.x + 2, area.y, text, area.width.saturating_sub(2) as usize, dim());
        }
        View::Ready(entries) => {
            let sel = cursor.then(|| app.selected_index(node));
            list(buf, area, app, node, &entries, sel);
        }
        View::Failed(message) => {
            Paragraph::new(message).style(red()).wrap(Wrap { trim: true }).render(area, buf);
        }
        View::Loading => {
            let text = if app.online { format!("{} loading", spinner(app)) } else { String::new() };
            buf.set_stringn(area.x + 2, area.y, text, area.width.saturating_sub(2) as usize, dim());
        }
    }
}

/// Are these the tracks of one album?  Then the artist need not be
/// repeated in each line.
fn one_album(entries: &[Entry]) -> bool {
    let mut songs = entries.iter().filter_map(|e| e.song()).take(60);
    let Some(first) = songs.next() else {
        return false;
    };
    !first.album.is_empty() && songs.all(|s| s.album == first.album && s.album_artist == first.album_artist)
}

#[derive(Clone, Copy, PartialEq)]
enum Rows {
    /// `Artist – Title`
    Plain,
    /// `3 Title`
    Album,
    /// Title, artist and album in columns.
    Table,
}

fn list(buf: &mut Buffer, area: Rect, app: &App, node: &Node, entries: &Arc<Vec<Entry>>, sel: Option<usize>) {
    let height = area.height as usize;
    if height == 0 || area.width < 4 {
        return;
    }

    let offset = sel.map_or(0, |s| s.saturating_sub(height / 2).min(entries.len().saturating_sub(height)));
    let rows = if one_album(entries) && matches!(node, Node::Dir(_) | Node::Album { .. }) {
        // only where the list is an album, not a playlist which
        // happens to contain songs of just one
        Rows::Album
    } else if area.width >= 76 {
        Rows::Table
    } else {
        Rows::Plain
    };
    let playing = app.current.as_ref().filter(|_| app.status.as_ref().is_some_and(|s| s.state != PlayState::Stop));

    for (row, (index, entry)) in entries.iter().enumerate().skip(offset).take(height).enumerate() {
        let y = area.y + row as u16;
        // the cursor is one inverted line; colors inside it would be noise
        let plain = sel == Some(index);
        let paint = |style: Style| if plain { Style::new() } else { style };

        let (left, right): (Vec<Span>, Vec<Span>) = match entry {
            Entry::Header(text) => {
                let line = Line::from(vec![Span::styled(format!("  {text} "), accent().add_modifier(Modifier::BOLD))]);
                let used = line.width() as u16;
                buf.set_line(area.x, y, &line, area.width);
                let rule = "─".repeat(area.width.saturating_sub(used) as usize);
                buf.set_stringn(area.x + used, y, rule, area.width.saturating_sub(used) as usize, dim());
                continue;
            }
            Entry::Node { node: target, label, note, badge } => {
                let left = vec![Span::raw("  "), Span::raw(label.clone())];
                let mut right = Vec::new();
                if app.is_favorite_node(target) {
                    right.push(Span::styled("♥ ", paint(Style::new().fg(theme::heart()))));
                }
                if let Some((glyph, style)) = mark(*badge) {
                    right.push(Span::styled(format!("{glyph} "), paint(style)));
                }
                if !note.is_empty() {
                    right.push(Span::styled(format!("{note} "), paint(dim())));
                }
                right.push(Span::styled("› ", paint(dim())));
                (left, right)
            }
            Entry::Song(song) => {
                let is_playing = playing.is_some_and(|p| match (node, song.id, p.id) {
                    (Node::Queue, Some(a), Some(b)) => a == b,
                    _ => p.uri == song.uri,
                });
                song_row(app, song, rows, is_playing, plain, area.width)
            }
        };

        let right_width: u16 = right.iter().map(|s| width(&s.content)).sum();
        let room = area.width.saturating_sub(right_width + 1);

        // shorten the last part of the left side, which is the name
        let mut left = left;
        let fixed: u16 = left.iter().rev().skip(1).map(|s| width(&s.content)).sum();
        if let Some(name) = left.last_mut() {
            name.content = fit(&name.content, room.saturating_sub(fixed)).into();
        }

        if plain {
            buf.set_style(Rect::new(area.x, y, area.width, 1), Style::new().add_modifier(Modifier::REVERSED));
        }
        buf.set_line(area.x, y, &Line::from(left), room);
        buf.set_line(area.right().saturating_sub(right_width), y, &Line::from(right), right_width);
    }
}

/// A text in exactly this number of cells.
fn cell(text: &str, w: u16) -> String {
    let text = fit(text, w.saturating_sub(2));
    let pad = w.saturating_sub(width(&text)) as usize;
    format!("{text}{}", " ".repeat(pad))
}

fn song_row(app: &App, song: &Song, rows: Rows, playing: bool, plain: bool, w: u16) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let paint = |style: Style| if plain { Style::new() } else { style };
    let lit = if playing { paint(accent()) } else { Style::new() };

    let mut left = vec![if playing { Span::styled("▶ ", paint(accent())) } else { Span::raw("  ") }];
    match rows {
        Rows::Album => {
            let number = song.track.map_or("  ".to_owned(), |n| format!("{n:>2}"));
            left.push(Span::styled(format!("{number} "), paint(dim())));
            left.push(Span::styled(song.title().to_owned(), lit));
        }
        Rows::Table => {
            // what is left after the marks and the time, shared out
            let room = w.saturating_sub(2 + 12);
            let (artist_w, album_w) = (room * 27 / 100, room * 28 / 100);
            let title_w = room - artist_w - album_w;
            left.push(Span::styled(cell(song.title(), title_w), lit));
            left.push(Span::styled(cell(&song.artist, artist_w), if playing { lit } else { Style::new() }));
            left.push(Span::styled(song.album.clone(), paint(dim())));
        }
        Rows::Plain => {
            let name = if song.artist.is_empty() { song.title().to_owned() } else { format!("{} – {}", song.artist, song.title()) };
            left.push(Span::styled(name, lit));
        }
    }

    let mut right = Vec::new();
    if app.is_favorite(&song.uri) {
        right.push(Span::styled("♥ ", paint(Style::new().fg(theme::heart()))));
    }
    if let Some((glyph, style)) = mark(song.source()) {
        right.push(Span::styled(format!("{glyph} "), paint(style)));
    }
    if let Some(duration) = song.duration {
        right.push(Span::styled(format!("{:>5} ", fmt_time(duration)), paint(dim())));
    }

    (left, right)
}

// ---- covers and what is next to the list ------------------------------------------

/// The number of cells of the largest square which fits; cells are
/// not square.
fn cover_size(app: &App, max_cols: u16, max_rows: u16) -> (u16, u16) {
    let font = app.picker.font_size();
    let (fw, fh) = (font.width.max(1) as u32, font.height.max(1) as u32);
    let mut cols = max_cols as u32;
    let mut rows = (cols * fw).div_ceil(fh);
    if rows > max_rows as u32 {
        rows = max_rows as u32;
        cols = (rows * fh / fw).min(max_cols as u32);
    }
    (cols as u16, rows as u16)
}

/// Draws a cover into the top left of this area and returns the
/// number of lines it needs (also while it is still loading).
fn cover(f: &mut Frame, area: Rect, app: &mut App, key: &str, max_rows: u16) -> u16 {
    if app.cover_missing(key) || area.width < 4 || max_rows < 2 {
        return 0;
    }

    let (cols, rows) = cover_size(app, area.width, max_rows);

    if let Some(pk) = app.prepare_proto(key, cols, rows) {
        if let Some(proto) = app.proto(&pk) {
            let size = proto.size();
            let rect = Rect::new(area.x, area.y, size.width.min(area.width), size.height.min(area.height));
            f.render_widget(Image::new(proto), rect);
        }
    }

    rows
}

fn preview(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(entry) = app.selected() else {
        return;
    };

    // what there is to say about the selection
    let lines = match &entry {
        Entry::Song(song) => details(app, song),
        Entry::Node { node, label, .. } => match app.entries(node) {
            Some(entries) => summary(label, node, &entries),
            None => vec![Line::styled(label.clone(), bold())],
        },
        Entry::Header(_) => return,
    };

    let cover_key = app.preview_cover().map(|(key, _)| key);
    let text_rows = lines.len() as u16;

    // The text goes next to the cover or below it, whichever leaves
    // less of the area empty: next to it, unless the cover would be
    // much smaller that way, as in a narrow and tall area.  Under a
    // song there is nothing else, so its cover can be as tall as the
    // area; under a list there is what it contains.
    const TEXT: u16 = 28;
    let song = matches!(entry, Entry::Song(_));
    let beside_cols = (area.width * if song { 60 } else { 46 } / 100).min(area.width.saturating_sub(TEXT + 3));
    let beside_rows = if song { area.height } else { area.height * 56 / 100 };
    let stacked_rows = if song { area.height.saturating_sub(text_rows + 1) } else { area.height * 45 / 100 };
    let beside = beside_cols >= 8 && cover_size(app, beside_cols, beside_rows).0 * 3 >= cover_size(app, area.width, stacked_rows).0 * 2;
    let (max_cols, max_rows) = if beside { (beside_cols, beside_rows) } else { (area.width, stacked_rows) };
    let (cols, used) = match &cover_key {
        Some(key) => {
            let cover_area = Rect::new(area.x, area.y, max_cols, area.height);
            let used = cover(f, cover_area, app, key, max_rows);
            (cover_size(app, max_cols, max_rows).0, used)
        }
        None => (0, 0),
    };

    let mut y = area.y;
    if used > 0 && beside {
        let x = area.x + cols + 3;
        // all of the text, also where the cover is shorter than it
        let rows = used.max(text_rows).min(area.height);
        let text = Rect::new(x, area.y, area.right().saturating_sub(x), rows);
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), text);
        y += rows + 1;
    } else {
        if used > 0 {
            y += used + 1;
        }
        let rows = text_rows.min(area.bottom().saturating_sub(y));
        f.render_widget(Paragraph::new(lines), Rect::new(area.x, y, area.width, rows));
        y += rows + 1;
    }

    if let Entry::Node { node, .. } = &entry {
        if y < area.bottom() {
            let rest = Rect::new(area.x, y, area.width, area.bottom() - y);
            column(f.buffer_mut(), rest, app, node, false);
        }
    }
}

/// The mark of what is from a streaming service: a shape for the
/// service, in another color if it is better than CD quality.
fn mark(source: Source) -> Option<(&'static str, Style)> {
    let glyph = match source.service()? {
        Service::Tidal => "◆",
        Service::Qobuz => "●",
    };
    Some((glyph, if source.hires() { Style::new().fg(theme::yellow()) } else { accent() }))
}

/// `◆ TIDAL HI-RES`
fn source_tag(source: Source) -> Option<(String, Style)> {
    let (glyph, style) = mark(source)?;
    let quality = if source.hires() { " HI-RES" } else { "" };
    Some((format!("{glyph} {}{quality}", source.name().to_uppercase()), style))
}

fn source_line(source: Source) -> Option<Line<'static>> {
    source_tag(source).map(|(text, style)| Line::styled(text, style))
}

/// A few lines about a list: for an album its artist, year, length
/// and quality.
fn summary(label: &str, node: &Node, entries: &[Entry]) -> Vec<Line<'static>> {
    let songs: Vec<&Song> = entries.iter().filter_map(|e| e.song()).collect();
    let nodes: Vec<&Node> = entries
        .iter()
        .filter_map(|e| match e {
            Entry::Node { node, .. } => Some(node),
            _ => None,
        })
        .collect();
    let total: f32 = songs.iter().filter_map(|s| s.duration).sum();
    let mut lines = Vec::new();

    let length = if total > 0.0 { format!(" · {}", fmt_time(total)) } else { String::new() };

    let album = matches!(node, Node::Dir(_) | Node::Album { .. }) && one_album(entries);
    let Some(first) = songs.first().filter(|_| album) else {
        lines.push(Line::styled(label.to_owned(), bold()));
        let mut parts = Vec::new();
        let albums = nodes.iter().filter(|n| matches!(n, Node::Album { .. })).count();
        let artists = nodes.iter().filter(|n| matches!(n, Node::Artist { .. })).count();
        if albums > 0 {
            parts.push(plural(albums, "album", "albums"));
        }
        if artists > 0 {
            parts.push(plural(artists, "artist", "artists"));
        }
        let others = nodes.len() - albums - artists;
        if others > 0 {
            let (one, many) = if matches!(node, Node::Playlists | Node::Searches) { ("entry", "entries") } else { ("folder", "folders") };
            parts.push(plural(others, one, many));
        }
        if !songs.is_empty() {
            parts.push(format!("{}{length}", plural(songs.len(), "song", "songs")));
        }
        if !parts.is_empty() {
            lines.push(Line::styled(parts.join(" · "), dim()));
        }
        return lines;
    };

    lines.push(Line::styled(first.album.clone(), bold()));
    let artist = if first.album_artist.is_empty() { &first.artist } else { &first.album_artist };
    if !artist.is_empty() {
        lines.push(Line::raw(artist.clone()));
    }
    lines.push(Line::raw(""));

    let mut facts = Vec::new();
    if let Some(year) = first.date.get(..4) {
        facts.push(year.to_owned());
    }
    let discs = songs.iter().filter_map(|s| s.disc).max().unwrap_or(1);
    if discs > 1 {
        facts.push(format!("{discs} discs"));
    }
    facts.push(format!("{}{length}", plural(songs.len(), "track", "tracks")));
    lines.push(Line::styled(facts.join(" · "), dim()));
    if let Some(genre) = first.tag("Genre") {
        lines.push(Line::styled(genre.to_owned(), dim()));
    }

    // the best quality in which any of it is available
    let source = songs.iter().map(|s| s.source()).find(|s| s.hires()).unwrap_or(first.source());
    match source_line(source) {
        Some(line) => lines.push(line),
        None => {
            let format = fmt_audio(&first.format);
            let text = if format.is_empty() { "Local".to_owned() } else { format!("Local · {format}") };
            lines.push(Line::styled(text, dim()));
        }
    }
    lines
}

fn field(lines: &mut Vec<Line<'static>>, name: &str, value: String, style: Style) {
    if !value.is_empty() {
        lines.push(Line::from(vec![Span::styled(format!("{name:<9}"), dim()), Span::styled(value, style)]));
    }
}

fn details(app: &App, song: &Song) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(song.title().to_owned(), bold())];
    if !song.artist.is_empty() {
        lines.push(Line::raw(song.artist.clone()));
    }
    lines.push(Line::raw(""));

    let album = match song.date.get(..4) {
        Some(year) if !song.album.is_empty() => format!("{} ({year})", song.album),
        _ => song.album.clone(),
    };
    field(&mut lines, "Album", album, Style::new());
    if song.album_artist != song.artist {
        field(&mut lines, "By", song.album_artist.clone(), Style::new());
    }
    let track = match (song.disc, song.track) {
        (Some(d), Some(t)) if d > 1 => format!("{t} (disc {d})"),
        (_, Some(t)) => t.to_string(),
        _ => String::new(),
    };
    field(&mut lines, "Track", track, Style::new());
    field(&mut lines, "Length", song.duration.map(fmt_time).unwrap_or_default(), Style::new());
    field(&mut lines, "Genre", song.tag("Genre").unwrap_or_default().to_owned(), Style::new());
    field(&mut lines, "Composer", song.tag("Composer").unwrap_or_default().to_owned(), Style::new());
    let (source, style) = source_tag(song.source()).unwrap_or(("Local".to_owned(), Style::new()));
    field(&mut lines, "Source", source, style);
    field(&mut lines, "Format", fmt_audio(&song.format), Style::new());
    if app.is_favorite(&song.uri) {
        field(&mut lines, "", "♥ favorite".into(), Style::new().fg(theme::heart()));
    }
    if song.source() == Source::Local {
        lines.push(Line::raw(""));
        lines.push(Line::styled(song.uri.clone(), dim()));
    }
    lines
}

// ---- what is playing -----------------------------------------------------------------

/// The bar at the bottom of most tabs.
fn now_playing(f: &mut Frame, area: Rect, app: &mut App) {
    if area.height < 3 {
        return;
    }
    let Some(status) = app.status.clone() else {
        return;
    };
    let song = app.current.clone().filter(|_| status.state != PlayState::Stop);

    let mut x = area.x + 1;
    if let Some((key, _)) = app.playing_cover().filter(|_| song.is_some()) {
        let used = cover(f, Rect::new(x, area.y, 12.min(area.width), area.height), app, &key, area.height);
        if used > 0 {
            let font = app.picker.font_size();
            x += (used as u32 * font.height.max(1) as u32 / font.width.max(1) as u32) as u16 + 2;
        }
    }
    let Some(inner_width) = area.right().checked_sub(x + 1).filter(|w| *w >= 10) else {
        return;
    };
    let inner = Rect::new(x, area.y, inner_width, area.height);

    // options and volume, at the right of the first line
    let flags = flags(&status);
    let flags_width = flags.width() as u16;

    let Some(song) = song else {
        let text = if status.error.is_empty() { "Nothing is playing".to_owned() } else { status.error.clone() };
        let style = if status.error.is_empty() { dim() } else { red() };
        f.render_widget(Line::styled(fit(&text, inner.width), style), Rect::new(inner.x, inner.y + 1, inner.width, 1));
        f.render_widget(flags, Rect::new(inner.right().saturating_sub(flags_width), inner.y, flags_width.min(inner.width), 1));
        return;
    };

    // 1: what
    let symbol = if status.state == PlayState::Play { "▶ " } else { "⏸ " };
    let room = inner.width.saturating_sub(flags_width + 4);
    let title = fit(song.title(), room);
    let mut spans = vec![Span::styled(symbol, accent()), Span::styled(title.clone(), bold())];
    let rest = room.saturating_sub(width(&title));
    if !song.artist.is_empty() && rest > 8 {
        spans.push(Span::raw(format!("  {}", fit(&song.artist, rest - 2))));
    }
    f.render_widget(Line::from(spans), Rect::new(inner.x, inner.y, inner.width, 1));
    f.render_widget(flags, Rect::new(inner.right().saturating_sub(flags_width), inner.y, flags_width.min(inner.width), 1));

    // 2: where
    let mut line = vec![Span::raw("  ")];
    line.extend(progress(&status, inner.width.saturating_sub(2)));
    f.render_widget(Line::from(line), Rect::new(inner.x, inner.y + 1, inner.width, 1));

    // 3: how
    let mut spans = vec![Span::raw("  ")];
    spans.extend(quality(&song, &status));
    if !song.album.is_empty() {
        let used: u16 = spans.iter().map(|s| width(&s.content)).sum();
        spans.push(Span::styled(fit(&song.album, inner.width.saturating_sub(used + 12)), dim()));
    }
    if let Some(pos) = status.song_pos {
        let text = format!("{}/{}", pos + 1, status.queue_len);
        let w = width(&text);
        f.render_widget(Line::styled(text, dim()), Rect::new(inner.right().saturating_sub(w), inner.y + 2, w.min(inner.width), 1));
    }
    f.render_widget(Line::from(spans), Rect::new(inner.x, inner.y + 2, inner.width, 1));
}

/// The options which are switched on, and the volume.
fn flags(status: &Status) -> Line<'static> {
    let mut spans = Vec::new();
    for (name, on) in [("random", status.random), ("repeat", status.repeat), ("single", status.single), ("consume", status.consume)] {
        if on {
            spans.push(Span::styled(format!("{name}  "), accent()));
        }
    }
    if let Some(volume) = status.volume {
        spans.push(Span::styled(format!("vol {volume}%"), dim()));
    }
    Line::from(spans)
}

/// `1:23 ━━━━━━──── 4:56`
fn progress(status: &Status, max: u16) -> Vec<Span<'static>> {
    let elapsed = fmt_time(status.elapsed());
    let total = if status.duration > 0.0 { fmt_time(status.duration) } else { "–:––".to_owned() };
    let bar = max.saturating_sub(width(&elapsed) + width(&total) + 2) as usize;
    let done = if status.duration > 0.0 {
        ((status.elapsed() / status.duration).clamp(0.0, 1.0) * bar as f32).round() as usize
    } else {
        0
    };
    vec![
        Span::styled(format!("{elapsed} "), dim()),
        Span::styled("━".repeat(done), accent()),
        Span::styled("─".repeat(bar - done.min(bar)), dim()),
        Span::styled(format!(" {total}"), dim()),
    ]
}

/// What is played and what becomes of it on the way to the DAC, as
/// rows of a table; a value is empty where MPD does not tell.
fn signal(status: &Status) -> [(&'static str, String); 3] {
    if let Some(name) = status.closed_output() {
        let nothing = format!("nothing: MPD can not open \"{name}\"");
        return [("Decoded as", fmt_audio(&status.audio)), ("To the DAC", nothing), ("Bit-perfect", String::new())];
    }
    let device = status.device_audio();
    [
        ("Decoded as", if device.is_empty() { String::new() } else { fmt_audio(&status.audio) }),
        // an MPD which does not tell what the device gets: what it
        // plays is the best guess
        ("To the DAC", fmt_audio(if device.is_empty() { &status.audio } else { device })),
        (
            "Bit-perfect",
            match status.bit_perfect() {
                Some(true) => "yes".to_owned(),
                Some(false) => "no".to_owned(),
                None => String::new(),
            },
        ),
    ]
}

/// Where the song comes from and what the DAC gets.
fn quality(song: &Song, status: &Status) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some((text, style)) = source_tag(song.source()) {
        spans.push(Span::styled(format!("{text}  "), style));
    }
    let audio = fmt_audio(&status.audio);
    if !audio.is_empty() {
        spans.push(Span::raw(format!("{audio}  ")));
    }
    // only where MPD says so: it alone knows what the device gets
    if status.bit_perfect() == Some(true) {
        spans.push(Span::styled("✓\u{a0}bit-perfect  ", Style::new().fg(theme::green())));
    }
    // MPD plays, but not where it is heard
    if status.closed_output().is_some() {
        spans.push(Span::styled("✗\u{a0}no\u{a0}output  ", red()));
    }
    if status.bitrate > 0 {
        // kept in one piece where the line is wrapped
        spans.push(Span::styled(format!("{}\u{a0}kbit/s  ", status.bitrate), dim()));
    }
    spans
}

/// The Queue and Lyrics tabs: what is playing, large, and the queue
/// or the lyrics next to it.
fn playing(f: &mut Frame, area: Rect, app: &mut App) {
    const TEXT_ROWS: u16 = 9;

    let status = app.status.clone();
    let song = app
        .current
        .clone()
        .filter(|_| status.as_ref().is_some_and(|s| s.state != PlayState::Stop));

    // the left side is as wide as the cover is
    let max_cols = (area.width * 40 / 100).saturating_sub(4);
    let (cols, _) = cover_size(app, max_cols, area.height.saturating_sub(TEXT_ROWS));
    let left = Rect::new(area.x + 2, area.y, cols.max(34).min(max_cols), area.height);

    let mut y = left.y;
    if let Some((key, _)) = app.playing_cover().filter(|_| song.is_some()) {
        let rows = area.height.saturating_sub(TEXT_ROWS);
        // while music plays the cover moves, if it was asked to
        // (not under a popup where it would be drawn over it)
        let covered = app.moving.paints_over() && matches!(app.mode, Mode::Help | Mode::Pick { .. } | Mode::Form { .. });
        let moves = app.moving.on()
            && !covered
            && status.as_ref().is_some_and(|s| s.state == PlayState::Play)
            && left.width >= 4
            && rows >= 2;
        let moved = moves
            && app.cover_image(&key).is_some_and(|image| {
                let (cols, rows) = cover_size(app, left.width, rows);
                app.moving.draw(f, Rect::new(left.x, left.y, cols, rows), &key, &image)
            });
        let used = if moved { cover_size(app, left.width, rows).1 } else { cover(f, left, app, &key, rows) };
        if used > 0 {
            y += used + 1;
        }
    }

    let mut lines: Vec<Line> = Vec::new();
    match (&song, &status) {
        (Some(song), Some(status)) => {
            lines.push(Line::styled(fit(song.title(), left.width), bold()));
            if !song.artist.is_empty() {
                lines.push(Line::raw(fit(&song.artist, left.width)));
            }
            let album = match song.date.get(..4) {
                Some(year) if !song.album.is_empty() => format!("{} ({year})", song.album),
                _ => song.album.clone(),
            };
            if !album.is_empty() {
                lines.push(Line::styled(fit(&album, left.width), dim()));
            }
            lines.push(Line::raw(""));

            let symbol = if status.state == PlayState::Play { "▶ " } else { "⏸ " };
            let mut line = vec![Span::styled(symbol, accent())];
            line.extend(progress(status, left.width.saturating_sub(2)));
            lines.push(Line::from(line));
            lines.push(Line::raw(""));

            let quality = quality(song, status);
            if !quality.is_empty() {
                lines.push(Line::from(quality));
            }
            lines.push(flags(status));
        }
        (None, Some(status)) => {
            if !status.error.is_empty() {
                lines.push(Line::styled(status.error.clone(), red()));
                lines.push(Line::raw(""));
            }
            lines.push(Line::styled("Nothing is playing", bold()));
            lines.push(Line::raw(""));
            let hints: &[(&str, &str)] = if status.queue_len > 0 {
                &[("space", "play the queue"), ("2 – 6", "your music"), ("/", "search")]
            } else {
                &[("2 – 6", "your music"), ("/", "search"), ("?", "all keys")]
            };
            for (key, what) in hints {
                lines.push(Line::from(vec![Span::styled(format!("{key:<7}"), accent()), Span::styled(*what, dim())]));
            }
            lines.push(Line::raw(""));
            lines.push(flags(status));
        }
        _ => {}
    }
    if y < left.bottom() {
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), Rect::new(left.x, y, left.width, left.bottom() - y));
    }

    let x = left.right() + 3;
    let Some(w) = area.right().checked_sub(x + 1).filter(|w| *w >= 20) else {
        return;
    };
    let mut right = Rect::new(x, area.y, w, area.height);

    // the meter, below the queue or the lyrics
    app.art.begin();
    if let Some(meter) = app.meter.as_mut().filter(|_| app.show_vu) {
        meter.want();
        let h = (right.height / 3).clamp(6, 11);
        if meter.seen() && right.height >= h + 8 && right.width > 12 {
            meter.step();
            crate::meters::draw(f, Rect::new(right.x + 2, right.bottom() - h, right.width - 2, h), meter, &mut app.art);
            right.height -= h + 1;
        }
    }

    if app.tab == Tab::Lyrics {
        lyrics(f, right, app, status.as_ref().filter(|_| song.is_some()));
        return;
    }

    let entries = app.entries(&Node::Queue);
    let count = entries.as_ref().map_or(0, |e| e.len());
    let total: f32 = entries.iter().flat_map(|e| e.iter()).filter_map(|e| e.song()?.duration).sum();
    let mut title = vec![Span::styled("  Queue", bold())];
    if count > 0 {
        title.push(Span::styled(format!("   {}   {}", plural(count, "song", "songs"), fmt_time(total)), dim()));
    }
    if let Some(text) = app.filter_of(&Node::Queue) {
        title.push(Span::styled(format!("   filter: {text}"), accent()));
    }
    f.render_widget(Line::from(title), Rect::new(right.x, right.y, right.width, 1));

    if right.height > 2 {
        let list_area = Rect::new(right.x, right.y + 2, right.width, right.height - 2);
        column(f.buffer_mut(), list_area, app, &Node::Queue, true);
    }
}

fn lyrics(f: &mut Frame, area: Rect, app: &App, status: Option<&Status>) {
    // who has them, once they are found
    let source = match app.lyrics() {
        Found::Ready(found) => found.source.clone(),
        _ => String::new(),
    };
    f.render_widget(
        Line::from(vec![Span::styled("  Lyrics", bold()), Span::styled(format!("   {source}"), dim())]),
        Rect::new(area.x, area.y, area.width, 1),
    );
    if area.height <= 2 || area.width <= 4 {
        return;
    }
    let inner = Rect::new(area.x + 2, area.y + 2, area.width - 2, area.height - 2);
    let message = |f: &mut Frame, text: String, style: Style| {
        f.render_widget(Paragraph::new(text).style(style).wrap(Wrap { trim: true }), inner);
    };

    let Some(status) = status.filter(|s| s.state != PlayState::Stop && app.current.is_some()) else {
        return message(f, "Nothing is playing".into(), dim());
    };
    let found = match app.lyrics() {
        Found::Ready(found) => found,
        Found::Loading => return message(f, format!("{} looking for the lyrics", spinner(app)), dim()),
        Found::Missing => return message(f, "No lyrics found for this song".into(), dim()),
        Found::Failed(text) => return message(f, text, red()),
    };
    if found.instrumental {
        return message(f, "♪  instrumental".into(), dim());
    }

    let height = inner.height as usize;
    let len = found.lines.len();
    let elapsed = status.elapsed();
    let current = found.current(elapsed);

    // keep the line which is being sung in the middle
    let start = if found.synced() {
        current.unwrap_or(0).saturating_sub(height / 2)
    } else if status.duration > 0.0 {
        ((elapsed / status.duration).clamp(0.0, 1.0) * len.saturating_sub(height) as f32) as usize
    } else {
        0
    }
    .min(len.saturating_sub(height));

    for (row, (index, (_, text))) in found.lines.iter().enumerate().skip(start).take(height).enumerate() {
        let style = match current {
            Some(c) if c == index => accent().add_modifier(Modifier::BOLD),
            Some(c) if index.abs_diff(c) > 3 => dim(),
            None if found.synced() => dim(),
            _ => Style::new(),
        };
        let text = if text.is_empty() && found.synced() { "♪".to_owned() } else { fit(text, inner.width) };
        f.render_widget(Line::styled(text, style), Rect::new(inner.x, inner.y + row as u16, inner.width, 1));
    }
}

// ---- the Info tab ---------------------------------------------------------------------

fn heading(text: &str) -> Line<'static> {
    Line::styled(text.to_owned(), accent().add_modifier(Modifier::BOLD))
}

/// What went wrong with a lookup, and that it is tried again.
fn failed(message: String) -> [Line<'static>; 2] {
    [Line::styled(message, red()), Line::styled("venus asks again in a while; R asks now", dim())]
}

/// Breaks a text into lines of at most this number of cells, between
/// words where it can.
fn wrapped(text: &str, max: usize) -> Vec<String> {
    let max = max.max(1);
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut used = 0;

    for word in text.split_whitespace() {
        let w = word.width();
        if used > 0 && used + 1 + w <= max {
            line.push(' ');
            line.push_str(word);
            used += 1 + w;
            continue;
        }
        if used > 0 {
            lines.push(std::mem::take(&mut line));
            used = 0;
        }
        // an address, for instance, is longer than a line
        for c in word.chars() {
            let cw = c.width().unwrap_or(0);
            if used > 0 && used + cw > max {
                lines.push(std::mem::take(&mut line));
                used = 0;
            }
            line.push(c);
            used += cw;
        }
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// Names and values in two columns.  `max`: the number of cells there
/// are; a value which is longer continues below itself.
fn facts(lines: &mut Vec<Line<'static>>, facts: &[(String, String)], max: u16) {
    let w = facts.iter().map(|(name, _)| width(name)).max().unwrap_or(0) as usize + 2;
    // too narrow for two columns: the paragraph breaks the lines
    let room = (max as usize).saturating_sub(w);
    for (name, value) in facts {
        let label = Span::styled(format!("{name:<w$}"), dim());
        if room < 12 {
            lines.push(Line::from(vec![label, Span::raw(value.clone())]));
            continue;
        }
        let mut parts = wrapped(value, room).into_iter();
        lines.push(Line::from(vec![label, Span::raw(parts.next().unwrap_or_default())]));
        lines.extend(parts.map(|part| Line::raw(format!("{:w$}{part}", ""))));
    }
}

/// Everything MPD says about this song.
fn tags(app: &App, song: &Song, playing: bool, max: u16) -> Vec<Line<'static>> {
    let mut rows: Vec<(String, String)> = Vec::new();
    let mut row = |name: &str, value: String| {
        if !value.is_empty() {
            rows.push((name.to_owned(), value));
        }
    };

    row("Title", song.title().to_owned());
    row("Artist", song.artist.clone());
    row("Album", song.album.clone());
    row("Album artist", song.album_artist.clone());
    row("Date", song.date.clone());
    row("Track", song.track.map(|t| t.to_string()).unwrap_or_default());
    row("Disc", song.disc.map(|d| d.to_string()).unwrap_or_default());
    row("Length", song.duration.map(fmt_time).unwrap_or_default());
    row(
        "Source",
        format!("{}{}", song.source().name(), if song.source().hires() { ", better than CD quality" } else { "" }),
    );
    row("File format", fmt_audio(&song.format));
    if let Some(status) = app.status.as_ref().filter(|_| playing) {
        for (name, value) in signal(status) {
            row(name, value);
        }
        row("Bit rate", if status.bitrate > 0 { format!("{} kbit/s", status.bitrate) } else { String::new() });
    }
    if app.is_favorite(&song.uri) {
        row("Favorite", "♥".to_owned());
    }

    // the long identifiers last
    let (ids, others): (Vec<_>, Vec<_>) = song.tags.iter().partition(|(k, _)| k.starts_with("MUSICBRAINZ_"));
    for (key, value) in others {
        row(key, value.clone());
    }
    row("URI", song.uri.clone());
    for (key, value) in ids {
        row(&key.replace("MUSICBRAINZ_", "MB ").to_lowercase().replace("mb ", "MB "), value.clone());
    }

    let mut lines = Vec::new();
    facts(&mut lines, &rows, max);
    lines
}

fn info(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(subject) = app.subject() else {
        let text = "Nothing is playing.  Press i on a song to see what is known about it.";
        f.render_widget(Line::styled(text, dim()), Rect::new(area.x + 2, area.y, area.width.saturating_sub(2), 1));
        return;
    };
    let song = &subject.song;
    let playing = !subject.pinned;

    // left: the cover and the tags
    let left_w = if area.width >= 90 { area.width * 42 / 100 } else { area.width.saturating_sub(4) };
    let left = Rect::new(area.x + 2, area.y, left_w.saturating_sub(2), area.height);
    let mut y = left.y;
    let key = song.cover_key();
    let used = cover(f, left, app, &key, area.height * 45 / 100);
    if used > 0 {
        y += used + 1;
    }
    if y < left.bottom() {
        let mut lines = vec![heading(if playing { "Playing" } else { "Song (esc: back to what is playing)" })];
        lines.extend(tags(app, song, playing, left.width));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), Rect::new(left.x, y, left.width, left.bottom() - y));
    }

    if area.width < 90 {
        return;
    }

    // right: what the world knows
    let x = left.right() + 3;
    let right = Rect::new(x, area.y, area.right().saturating_sub(x + 2), area.height);
    let mut lines: Vec<Line> = Vec::new();
    let waiting = |what: &str| Line::styled(format!("{} asking {what}", spinner(app)), dim());

    if let Some(key) = subject.album_key() {
        lines.push(heading(&format!("Album · {}", song.album)));
        match app.album_info(&key) {
            Found::Loading => lines.push(waiting(app.asking(&format!("album\t{key}")))),
            Found::Missing => lines.push(Line::styled("MusicBrainz does not know this album", dim())),
            Found::Failed(message) => lines.extend(failed(message)),
            Found::Ready(found) => {
                facts(&mut lines, &found.facts, right.width);
                if !found.review.is_empty() {
                    lines.push(Line::raw(""));
                    for paragraph in &found.review {
                        lines.push(Line::raw(paragraph.clone()));
                        lines.push(Line::raw(""));
                    }
                    lines.push(Line::styled(found.source.clone(), dim()));
                }

                // of this track where Tidal or Qobuz tells, else of the album
                let track = subject.credits_key().and_then(|k| match app.track_credits(&k) {
                    Found::Ready(credits) => Some(credits),
                    _ => None,
                });
                let (title, credits) = match &track {
                    Some(credits) => (format!("Credits · {}", song.title()), credits.as_slice()),
                    None => ("Credits".to_owned(), found.credits.as_slice()),
                };
                if !credits.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(heading(&title));
                    facts(&mut lines, credits, right.width);
                }
            }
        }
        lines.push(Line::raw(""));
    }

    if let Some(key) = subject.artist_key() {
        lines.push(heading(&format!("Artist · {key}")));
        match app.artist_info(&key) {
            Found::Loading => lines.push(waiting(app.asking(&format!("artist\t{key}")))),
            Found::Missing => lines.push(Line::styled("MusicBrainz does not know this artist", dim())),
            Found::Failed(message) => lines.extend(failed(message)),
            Found::Ready(found) => {
                facts(&mut lines, &found.facts, right.width);
                if !found.bio.is_empty() {
                    if !found.facts.is_empty() {
                        lines.push(Line::raw(""));
                    }
                    for paragraph in found.bio.lines().filter(|p| !p.trim().is_empty()) {
                        lines.push(Line::raw(paragraph.trim().to_owned()));
                        lines.push(Line::raw(""));
                    }
                    lines.push(Line::styled(found.bio_source.clone(), dim()));
                }
                if !found.similar.is_empty() {
                    lines.push(Line::raw(""));
                    lines.push(heading("Similar artists"));
                    lines.push(Line::raw(found.similar.join(" · ")));
                }
            }
        }
    }

    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).scroll((app.info_scroll, 0)), right);
}

// ---- the Server tab ---------------------------------------------------------------------

fn server(f: &mut Frame, area: Rect, app: &mut App) {
    let rows = app.server_rows();
    let sel = app.server_sel.min(rows.len().saturating_sub(1));
    let left = Rect::new(area.x + 2, area.y, (area.width / 2).saturating_sub(4), area.height);

    let mut lines: Vec<Line> = vec![heading("Outputs")];
    if app.server.is_none() {
        lines.push(Line::styled(if app.online { format!("{} loading", spinner(app)) } else { String::new() }, dim()));
    }
    for (index, row) in rows.iter().enumerate() {
        if *row == ServerRow::ReplayGain {
            lines.push(Line::raw(""));
            lines.push(heading("Playback"));
        }
        let (name, value, on) = match row {
            ServerRow::Output(id) => {
                let output = app.server.as_ref().and_then(|s| s.outputs.iter().find(|o| o.id == *id));
                let on = output.is_some_and(|o| o.enabled);
                let name = output.map_or(String::new(), |o| format!("{} ({})", o.name, o.plugin));
                (format!("{} {name}", if on { "●" } else { "○" }), if on { "on" } else { "off" }.to_owned(), on)
            }
            ServerRow::ReplayGain => {
                let mode = app.server.as_ref().map_or("", |s| s.replay_gain.as_str()).to_owned();
                ("Replay gain".to_owned(), mode.clone(), mode != "off" && !mode.is_empty())
            }
            ServerRow::Crossfade => {
                let seconds = app.status.as_ref().map_or(0, |s| s.crossfade);
                ("Crossfade".to_owned(), if seconds == 0 { "off".to_owned() } else { format!("{seconds} s") }, seconds > 0)
            }
            ServerRow::Update => ("Look for new music".to_owned(), "↵".to_owned(), false),
        };
        let room = left.width.saturating_sub(width(&value) + 4);
        let text = format!(" {}{} ", cell(&name, room), value);
        let style = if index == sel {
            Style::new().add_modifier(Modifier::REVERSED)
        } else if on {
            Style::new()
        } else {
            dim()
        };
        lines.push(Line::styled(text, style));
    }
    f.render_widget(Paragraph::new(lines), left);

    // right: what the server has
    let x = left.right() + 4;
    let right = Rect::new(x, area.y, area.right().saturating_sub(x + 2), area.height);
    let mut lines: Vec<Line> = vec![heading("Server")];
    let mut rows: Vec<(String, String)> = vec![("Address".to_owned(), app.label.clone())];
    if let Some(server) = &app.server {
        let get = |key: &str| server.stats.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let seconds = |key: &str| get(key).and_then(|v| v.parse::<u64>().ok());
        for (name, key) in [("Artists", "artists"), ("Albums", "albums"), ("Songs", "songs")] {
            if let Some(value) = get(key) {
                rows.push((name.to_owned(), value.to_owned()));
            }
        }
        for (name, key) in [("Music", "db_playtime"), ("Running for", "uptime"), ("Played", "playtime")] {
            if let Some(value) = seconds(key) {
                rows.push((name.to_owned(), fmt_long(value)));
            }
        }
    }
    for service in Service::ALL {
        let there = if app.has_library(service) || (service == Service::Tidal && app.has_tidal()) {
            "yes"
        } else if app.looking_for(service) {
            "…"
        } else if app.services().contains(&service) {
            "plays it, but shows no library"
        } else {
            "no"
        };
        rows.push((service.name().to_owned(), there.to_owned()));
    }
    if let Some(meter) = &app.meter {
        rows.push(("Meter".to_owned(), format!("{} from {}", meter.kind().title(), meter.source.label())));
    }
    if let Some(status) = app.status.as_ref().filter(|s| !s.audio.is_empty()) {
        rows.extend(signal(status).into_iter().map(|(name, value)| (name.to_owned(), value)).filter(|(_, value)| !value.is_empty()));
    }
    facts(&mut lines, &rows, right.width);
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), right);
}

// ---- the last line and what covers the screen ----------------------------------------------

fn footer(f: &mut Frame, area: Rect, app: &App) {
    let prompt = |label: &str, text: &str| {
        Line::from(vec![
            Span::styled(format!(" {label} "), accent().add_modifier(Modifier::BOLD)),
            Span::raw(text.to_owned()),
            Span::styled("▏", accent()),
        ])
    };

    let line = match &app.mode {
        Mode::Input { kind, text } => match kind {
            Input::Search => prompt("/", text),
            Input::Filter => prompt("filter:", text),
            Input::SaveQueue => prompt("save the queue as:", text),
            Input::Rename(old) => prompt(&format!("rename {old} to:"), text),
            Input::NewPlaylist(_) => prompt("name of the new playlist:", text),
        },
        Mode::Confirm(what) => {
            let question = match what {
                Confirm::ClearQueue => "Clear the whole queue?".to_owned(),
                Confirm::RemoveFromPlaylist { name, title, .. } => format!("Remove “{title}” from {name}?"),
                Confirm::DeletePlaylist(name) => format!("Delete the playlist {name}?"),
            };
            Line::from(vec![
                Span::styled(format!(" {question} "), bold()),
                Span::styled("y", accent()),
                Span::styled(" yes   any other key: no", dim()),
            ])
        }
        _ => match &app.toast {
            Some(toast) => {
                let style = if toast.error { red() } else { Style::new() };
                Line::styled(format!(" {}", fit(&toast.text, area.width.saturating_sub(2))), style)
            }
            None if !app.online && !app.link_error.is_empty() => {
                Line::styled(format!(" {}", fit(&app.link_error, area.width.saturating_sub(2))), dim())
            }
            None => {
                let hints: &[(&str, &str)] = match app.tab {
                    Tab::Queue => &[("↵", "play"), ("d", "remove"), ("J K", "move"), ("S", "save"), ("i", "info"), ("L", "lyrics"), ("v", "meter"), ("/", "search"), ("?", "help")],
                    Tab::Lyrics => &[("L", "back"), ("space", "pause"), ("n b", "next, previous"), ("v", "meter"), ("i", "info"), ("?", "help")],
                    Tab::Info => &[("j k", "scroll"), ("A", "album"), ("e", "artist"), ("E", "label"), ("B", "booklet"), ("C", "cover"), ("esc", "what is playing"), ("?", "help")],
                    Tab::Server => &[("j k", "move"), ("↵ ← →", "change"), ("u", "update"), ("?", "help")],
                    Tab::Stats => &[("← →", "page"), ("[ ]", "the time it is about"), ("j k", "scroll"), ("T", "back"), ("?", "help")],
                    Tab::Search => &[("/", "search"), ("ctrl-f", "by fields"), ("m", "where"), ("↵", "open / play"), ("a", "add"), ("o", "play all"), ("e", "artist"), ("?", "help")],
                    Tab::Playlists => &[("↵", "open / play"), ("a", "add"), ("o", "play all"), ("N", "rename"), ("d", "delete"), ("t", "filter"), ("?", "help")],
                    _ => &[("↵", "open / play"), ("a", "add"), ("w", "play next"), ("o", "play all"), ("t", "filter"), ("i", "info"), ("/", "search"), ("?", "help")],
                };
                let mut spans = vec![Span::raw(" ")];
                for (key, what) in hints {
                    spans.push(Span::styled(*key, accent()));
                    spans.push(Span::styled(format!(" {what}   "), dim()));
                }
                Line::from(spans)
            }
        },
    };
    f.render_widget(line, area);
}

fn popup(f: &mut Frame, title: &str, w: u16, h: u16) -> Rect {
    let area = f.area();
    let w = w.min(area.width.saturating_sub(2));
    let h = h.min(area.height.saturating_sub(2));
    let rect = Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h);
    f.render_widget(Clear, rect);
    if let Some(base) = theme::current().base() {
        f.buffer_mut().set_style(rect, base);
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(dim())
        .title(Span::styled(format!(" {title} "), bold()));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height)
}

fn help(f: &mut Frame, app: &App) {
    const LEFT: &[(&str, &str)] = &[
        ("1 … 9, 0", "the tabs; again: back to its top"),
        ("tab", "the next tab (shift: the one before)"),
        ("/", "search local music, Tidal and Qobuz"),
        ("ctrl-f", "search by artist, album, title, year…"),
        ("L", "lyrics of what is playing, and back"),
        ("i", "about this song, its album and artist"),
        ("E B C", "there: its label, booklet, whole cover"),
        ("T", "what was played, and how much of what"),
        ("", ""),
        ("space", "pause"),
        ("n  b", "next, previous"),
        (",  .", "10 seconds back, forward"),
        ("-  +", "volume"),
        ("s", "stop"),
        ("z x y c", "random, repeat, single, consume"),
        ("v  V", "next and previous meter, or none"),
        ("M", "meters with pixels, or with dots"),
        ("P  O", "next and previous theme (colours)"),
        ("X  W", "next and previous move of the cover"),
        ("", ""),
        ("D", "clear the queue"),
        ("Z", "shuffle the queue"),
        ("S", "save the queue as a playlist"),
        ("u", "look for new music"),
        ("R", "load again"),
        ("q", "quit"),
    ];
    const RIGHT: &[(&str, &str)] = &[
        ("↑ ↓  j k", "move (g G: first, last)"),
        ("→  l", "open"),
        ("←  h", "back"),
        ("↵", "open, or add the song and play it"),
        ("t", "narrow this list by typing (esc: all)"),
        ("", ""),
        ("a", "add to the queue"),
        ("w", "add it right after what is playing"),
        ("o", "replace the queue and play from here"),
        ("d", "remove from the queue or playlist"),
        ("J  K", "move down, up"),
        ("", ""),
        ("A", "the whole album of this song"),
        ("e", "everything of this artist"),
        ("r", "radio: songs like this one (Tidal)"),
        ("f", "favorite: song, album, artist or mix"),
        ("F", "the same for the list which is shown"),
        ("m", "search everywhere, local, Tidal, Qobuz"),
        ("p", "add to a playlist, or to a new one"),
        ("N", "rename the playlist"),
    ];

    let two = f.area().width >= 104;
    let rows = if two { LEFT.len().max(RIGHT.len()) } else { LEFT.len() + RIGHT.len() + 1 };
    let inner = popup(f, "Keys", if two { 102 } else { 56 }, rows as u16 + 5);
    let lines = |keys: &[(&'static str, &'static str)]| -> Vec<Line<'static>> {
        keys.iter().map(|(key, what)| Line::from(vec![Span::styled(format!("{key:<10}"), accent()), Span::raw(*what)])).collect()
    };

    let text_rows = inner.height.saturating_sub(3);
    if two {
        let half = inner.width / 2;
        f.render_widget(Paragraph::new(lines(LEFT)), Rect::new(inner.x, inner.y + 1, half, text_rows));
        f.render_widget(Paragraph::new(lines(RIGHT)), Rect::new(inner.x + half, inner.y + 1, inner.width - half, text_rows));
    } else {
        let mut all = lines(RIGHT);
        all.push(Line::raw(""));
        all.extend(lines(LEFT));
        f.render_widget(Paragraph::new(all), Rect::new(inner.x, inner.y + 1, inner.width, text_rows));
    }

    let services = app.services();
    let mut legend = Vec::new();
    for (service, plain, better) in [(Service::Tidal, Source::Tidal, Source::TidalHiRes), (Service::Qobuz, Source::Qobuz, Source::QobuzHiRes)] {
        if !services.contains(&service) {
            continue;
        }
        for (source, text) in [(plain, format!(" {}   ", service.name())), (better, " better than CD   ".to_owned())] {
            if let Some((glyph, style)) = mark(source) {
                legend.push(Span::styled(glyph, style));
                legend.push(Span::styled(text, dim()));
            }
        }
    }
    legend.push(Span::styled("♥", Style::new().fg(theme::heart())));
    legend.push(Span::styled(" favorite", dim()));
    if services.is_empty() && app.online {
        legend.push(Span::styled("   This MPD has only local music: no Tidal, no Qobuz.", dim()));
    }
    f.render_widget(Line::from(legend), Rect::new(inner.x, inner.bottom().saturating_sub(1), inner.width, 1));
}

fn form(f: &mut Frame, query: &Query, field: usize, scopes: &[Scope]) {
    let inner = popup(f, "Search", 64, Query::FIELDS.len() as u16 + 6);
    let name_style = |index: usize| if index == field { accent().add_modifier(Modifier::BOLD) } else { dim() };
    let mut lines = vec![Line::raw("")];
    for (index, name) in Query::FIELDS.iter().enumerate() {
        let mut spans = vec![Span::styled(format!("{name:<8}"), name_style(index))];
        spans.push(Span::raw(query.field(index).clone()));
        if index == field {
            spans.push(Span::styled("▏", accent()));
        }
        lines.push(Line::from(spans));
    }

    // where to search: chosen, not typed
    let mut spans = vec![Span::styled(format!("{:<8}", "In"), name_style(Query::FIELDS.len()))];
    for scope in scopes.iter().copied() {
        let style = if scope == query.scope { bold() } else { dim() };
        spans.push(Span::styled(format!("{}   ", scope.label()), style));
    }
    lines.push(Line::from(spans));

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("↑ ↓", accent()),
        Span::styled(" field   ", dim()),
        Span::styled("← →", accent()),
        Span::styled(" where   ", dim()),
        Span::styled("↵", accent()),
        Span::styled(" search   ", dim()),
        Span::styled("esc", accent()),
        Span::styled(" cancel", dim()),
    ]));
    f.render_widget(Paragraph::new(lines), inner);
}

fn pick(f: &mut Frame, app: &App, count: usize, sel: usize) {
    let mut names: Vec<String> = match app.playlists() {
        View::Ready(entries) => entries
            .iter()
            .filter_map(|e| match e {
                Entry::Node { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect(),
        View::Failed(message) => {
            let inner = popup(f, "Add to playlist", 50, 5);
            f.render_widget(Paragraph::new(message).style(red()).wrap(Wrap { trim: true }), inner);
            return;
        }
        View::Loading => {
            let inner = popup(f, "Add to playlist", 50, 5);
            f.render_widget(Line::styled(format!("{} loading", spinner(app)), dim()), inner);
            return;
        }
    };
    names.push("＋ a new playlist…".to_owned());

    let title = if count == 1 { "Add to playlist".to_owned() } else { format!("Add {count} songs to playlist") };
    let inner = popup(f, &title, 54, (names.len() as u16 + 2).clamp(5, 22));

    let sel = sel.min(names.len() - 1);
    let height = inner.height as usize;
    let offset = sel.saturating_sub(height / 2).min(names.len().saturating_sub(height));
    for (row, (index, name)) in names.iter().enumerate().skip(offset).take(height).enumerate() {
        let rect = Rect::new(inner.x, inner.y + row as u16, inner.width, 1);
        let style = if index == sel {
            Style::new().add_modifier(Modifier::REVERSED)
        } else if index == names.len() - 1 {
            accent()
        } else {
            Style::new()
        };
        f.render_widget(Line::styled(format!(" {}", cell(name, inner.width.saturating_sub(1))), style), rect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_values_continue_below_themselves() {
        assert_eq!(wrapped("Lou Reed, David Bowie, Mick Ronson", 20), ["Lou Reed, David", "Bowie, Mick Ronson"]);
        assert_eq!(wrapped("  one   two  ", 20), ["one two"]);
        assert_eq!(wrapped("exactly ten", 11), ["exactly ten"]);
        assert_eq!(wrapped("https://a.example/booklet.pdf", 10), ["https://a.", "example/bo", "oklet.pdf"]);
        assert_eq!(wrapped("a https://a.example/b", 10), ["a", "https://a.", "example/b"]);
        // wide characters take two cells
        assert_eq!(wrapped("日本語 日本", 6), ["日本語", "日本"]);
        assert_eq!(wrapped("", 10), [""]);

        let rows = [("Role".to_owned(), "Lou Reed, David Bowie, Mick Ronson".to_owned()), ("Bass".to_owned(), "Herbie".to_owned())];
        let text = |max: u16| {
            let mut lines = Vec::new();
            facts(&mut lines, &rows, max);
            lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect::<Vec<_>>()
        };
        assert_eq!(text(26), ["Role  Lou Reed, David", "      Bowie, Mick Ronson", "Bass  Herbie"]);
        assert_eq!(text(80), ["Role  Lou Reed, David Bowie, Mick Ronson", "Bass  Herbie"]);
        // no room for two columns
        assert_eq!(text(12), ["Role  Lou Reed, David Bowie, Mick Ronson", "Bass  Herbie"]);
    }
}
