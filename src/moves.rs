//! The cover in motion, where the terminal shows images and only when
//! asked for.  The moves are those of livefetch, which makes all the
//! frames of a loop before it shows any; here a frame is made when it
//! is shown, since a cover is large and there are many of them.

use std::f32::consts::PI;
use std::time::Instant;

use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use ratatui::Frame;
use ratatui::layout::Rect;

use crate::gfx::Pixmap;
use crate::meter_art::MeterArt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Move {
    Still,
    /// Round, and turning like a record.
    Record,
    /// Around the vertical axis, like a coin.
    Spin,
    /// The same, showing its back (the cover mirrored, in the shade).
    Flip,
    /// Rocking from side to side on its base.
    Swing,
    /// Up and down, gently.
    Float,
    /// Two quick beats and a rest.
    Heartbeat,
    /// Rippling like a flag.
    Wave,
    /// A band of light crosses it now and then.
    Shine,
}

impl Move {
    pub const ALL: [Move; 9] =
        [Move::Still, Move::Record, Move::Spin, Move::Flip, Move::Swing, Move::Float, Move::Heartbeat, Move::Wave, Move::Shine];

    pub fn name(self) -> &'static str {
        match self {
            Move::Still => "still",
            Move::Record => "record",
            Move::Spin => "spin",
            Move::Flip => "flip",
            Move::Swing => "swing",
            Move::Float => "float",
            Move::Heartbeat => "heartbeat",
            Move::Wave => "wave",
            Move::Shine => "shine",
        }
    }

    pub fn parse(name: &str) -> Option<Move> {
        let wanted = name.trim().to_lowercase();
        Move::ALL.into_iter().find(|kind| kind.name() == wanted)
    }

    /// The names of all moves, for a message.
    pub fn names() -> String {
        Move::ALL.map(Move::name).join(", ")
    }

    /// The next move, or the one before.
    pub fn step(self, forward: bool) -> Move {
        let n = Move::ALL.len();
        let i = Move::ALL.iter().position(|kind| *kind == self).unwrap_or(0);
        Move::ALL[(i + if forward { 1 } else { n - 1 }) % n]
    }

    /// The seconds which a loop takes: slower than in livefetch, where
    /// a logo moves for a moment; this goes on for a whole album.
    fn period(self) -> f32 {
        match self {
            Move::Still => 1.0,
            // 33 1/3 turns in a minute
            Move::Record => 1.8,
            Move::Spin => 4.0,
            Move::Flip => 5.0,
            Move::Swing => 3.2,
            Move::Float => 4.0,
            Move::Heartbeat => 1.3,
            Move::Wave => 3.0,
            Move::Shine => 5.0,
        }
    }
}

// ---- the frames ------------------------------------------------------------

/// The picture (premultiplied) on a canvas of this size: its point
/// `from` is at `to` there, and around it the picture is turned by
/// `angle` (clockwise) and scaled by `scale` (a negative width mirrors
/// it); `light` darkens it.  Still premultiplied.
fn placed(pre: &RgbaImage, size: (u32, u32), from: (f32, f32), to: (f32, f32), angle: f32, scale: (f32, f32), light: f32) -> RgbaImage {
    let (w, h) = (pre.width() as i64, pre.height() as i64);
    let source: &[u8] = pre.as_raw();
    let (sin, cos) = angle.sin_cos();
    let mut out = vec![0u8; (size.0 * size.1 * 4) as usize];
    let at = |x: i64, y: i64| -> [f32; 4] {
        if x < 0 || y < 0 || x >= w || y >= h {
            return [0.0; 4];
        }
        let i = ((y * w + x) * 4) as usize;
        [source[i] as f32, source[i + 1] as f32, source[i + 2] as f32, source[i + 3] as f32]
    };
    for (y, row) in out.chunks_exact_mut(size.0 as usize * 4).enumerate() {
        let dy = y as f32 + 0.5 - to.1;
        for x in 0..size.0 as usize {
            let pixel = &mut row[x * 4..x * 4 + 4];
            // where this pixel comes from in the picture
            let dx = x as f32 + 0.5 - to.0;
            let sx = (dx * cos + dy * sin) / scale.0 + from.0 - 0.5;
            let sy = (-dx * sin + dy * cos) / scale.1 + from.1 - 0.5;
            if sx <= -1.0 || sy <= -1.0 || sx >= w as f32 || sy >= h as f32 {
                continue;
            }
            let (x0, y0) = (sx.floor(), sy.floor());
            let (fx, fy) = (sx - x0, sy - y0);
            let (x0, y0) = (x0 as i64, y0 as i64);
            let (a, b, c, d) = (at(x0, y0), at(x0 + 1, y0), at(x0, y0 + 1), at(x0 + 1, y0 + 1));
            for i in 0..4 {
                let top = a[i] + (b[i] - a[i]) * fx;
                let bottom = c[i] + (d[i] - c[i]) * fx;
                let value = top + (bottom - top) * fy;
                pixel[i] = (if i < 3 { value * light } else { value }).round() as u8;
            }
        }
    }
    RgbaImage::from_raw(size.0, size.1, out).unwrap_or_default()
}

/// Cuts a record out of the frame: round, with a hole for the spindle.
fn cut_round(frame: &mut RgbaImage, centre: (f32, f32), radius: f32) {
    let hole = radius * 0.045;
    for (x, y, pixel) in frame.enumerate_pixels_mut() {
        let d = (x as f32 + 0.5 - centre.0).hypot(y as f32 + 0.5 - centre.1);
        let keep = (radius - d + 0.5).clamp(0.0, 1.0) * (d - hole + 0.5).clamp(0.0, 1.0);
        if keep < 1.0 {
            for c in &mut pixel.0 {
                *c = (*c as f32 * keep) as u8;
            }
        }
    }
}

/// Columns ride a wave which travels, lit on the slopes which face
/// the light.
fn wave(base: &RgbaImage, phase: f32) -> RgbaImage {
    let (w, h) = base.dimensions();
    let amplitude = h as f32 * 0.035;
    let mut out = RgbaImage::new(w, h);
    for x in 0..w {
        let angle = 2.0 * PI * 1.4 * x as f32 / w as f32 - phase;
        let dy = (amplitude * angle.sin()).round() as i64;
        let light = 1.0 + 0.16 * angle.cos();
        for y in 0..h as i64 {
            let from = y - dy;
            if !(0..h as i64).contains(&from) {
                continue;
            }
            let mut p = *base.get_pixel(x, from as u32);
            let alpha = p.0[3] as f32;
            for c in &mut p.0[..3] {
                *c = (*c as f32 * light).min(alpha) as u8;
            }
            out.put_pixel(x, y as u32, p);
        }
    }
    out
}

/// A slanted band of light at `centre`, in pixels from the left.
fn shine(frame: &mut RgbaImage, centre: f32, band: f32) {
    for (x, y, p) in frame.enumerate_pixels_mut() {
        let glow = (1.0 - (x as f32 + y as f32 * 0.5 - centre).abs() / band).max(0.0) * 0.65;
        if glow > 0.0 && p.0[3] > 0 {
            let alpha = p.0[3] as f32;
            for c in &mut p.0[..3] {
                *c = (*c as f32 + (alpha - *c as f32) * glow) as u8;
            }
        }
    }
}

fn unpremultiply(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let a = p.0[3] as u32;
        if a > 0 && a < 255 {
            for c in &mut p.0[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

/// The picture (premultiplied; it is in the top left of a canvas of
/// this size) at the moment `t`, 0 to 1, of the loop of a move.
pub fn frame(pre: &RgbaImage, size: (u32, u32), kind: Move, t: f32) -> RgbaImage {
    let (w, h) = (pre.width() as f32, pre.height() as f32);
    let centre = (w / 2.0, h / 2.0);
    let base = (w / 2.0, h * 0.98);
    let about = |point: (f32, f32), angle: f32, scale: (f32, f32), light: f32| placed(pre, size, point, point, angle, scale, light);
    let mut out = match kind {
        Move::Still => about(centre, 0.0, (1.0, 1.0), 1.0),
        Move::Record => {
            let mut out = about(centre, 2.0 * PI * t, (1.0, 1.0), 1.0);
            cut_round(&mut out, centre, w.min(h) / 2.0 - 0.5);
            out
        }
        // half a turn in a loop: to its edge and back
        Move::Spin => about(centre, 0.0, ((PI * t).cos().abs().max(0.04), 1.0), 1.0),
        Move::Flip => {
            // the front for the first and the last quarter, the back
            // between them; both grow dim as they turn to their edge
            let cos = (2.0 * PI * t).cos();
            let light = if cos >= 0.0 { 1.0 } else { 0.6 } * (0.7 + 0.3 * cos.abs());
            about(centre, 0.0, (if cos >= 0.0 { cos.max(0.04) } else { cos.min(-0.04) }, 1.0), light)
        }
        // small enough that its corners stay on the canvas
        Move::Swing => about(base, 6f32.to_radians() * (2.0 * PI * t).sin(), (0.82, 0.82), 1.0),
        Move::Float => placed(pre, size, centre, (centre.0, centre.1 + 0.05 * h * (2.0 * PI * t).sin()), 0.0, (0.9, 0.9), 1.0),
        Move::Heartbeat => {
            let beat = |at: f32| (-((t - at) / 0.045).powi(2)).exp();
            let s = 0.86 + 0.14 * beat(0.16) + 0.09 * beat(0.36);
            about(centre, 0.0, (s, s), 1.0)
        }
        Move::Wave => wave(&about(centre, 0.0, (0.9, 0.9), 1.0), 2.0 * PI * t),
        Move::Shine => {
            let mut out = about(centre, 0.0, (1.0, 1.0), 1.0);
            // it crosses in the first third of the loop
            let band = w * 0.18;
            if t < 0.34 {
                shine(&mut out, -band + t / 0.34 * (w + h * 0.5 + 2.0 * band), band);
            }
            out
        }
    };
    unpremultiply(&mut out);
    out
}

// ---- on the screen ---------------------------------------------------------

/// Among the images of venus in the terminal, the one which is this.
const IMAGE: u32 = 16;

/// The cover of the main screen and how it moves.
pub struct Moving {
    pub kind: Move,
    art: MeterArt,
    /// Where in the loop it is, 0 to 1, and when it was drawn last.
    at: f32,
    last: Option<Instant>,
    /// The cover which is shown, made for the size it has: which one,
    /// the canvas, and the picture.
    base: Option<(String, (u32, u32), RgbaImage)>,
}

impl Moving {
    pub fn new(art: &MeterArt, kind: Move) -> Moving {
        Moving { kind, art: art.another(IMAGE), at: 0.0, last: None, base: None }
    }

    /// Does the cover move, where the terminal can show that?
    pub fn on(&self) -> bool {
        self.kind != Move::Still && self.art.available()
    }

    /// Does it go over a popup which is open?
    pub fn paints_over(&self) -> bool {
        self.art.paints_over()
    }

    pub fn possible(&self) -> bool {
        self.art.available()
    }

    /// Is the picture on the screen older than what it should show?
    pub fn waiting(&self) -> bool {
        self.art.waiting()
    }

    /// Draws the cover `key` into these cells, as it is now; `false`
    /// if that is not possible.
    pub fn draw(&mut self, f: &mut Frame, rect: Rect, key: &str, cover: &DynamicImage) -> bool {
        let now = Instant::now();
        let dt = self.last.map_or(0.0, |last| now.duration_since(last).as_secs_f32()).min(0.25);
        self.last = Some(now);
        self.at = (self.at + dt / self.kind.period()).fract();

        let (kind, at, base) = (self.kind, self.at, &mut self.base);
        self.art.begin();
        self.art.moving(f, rect, |canvas: &mut Pixmap| {
            let size = (canvas.w as u32, canvas.h as u32);
            if !base.as_ref().is_some_and(|(of, made_for, _)| of == key && *made_for == size) {
                // as large as fits, in the top left like the still one
                let fit = (size.0 as f32 / cover.width().max(1) as f32).min(size.1 as f32 / cover.height().max(1) as f32);
                let (w, h) = ((cover.width() as f32 * fit).round().max(1.0) as u32, (cover.height() as f32 * fit).round().max(1.0) as u32);
                let mut pre = cover.resize_exact(w, h, FilterType::Triangle).into_rgba8();
                for p in pre.pixels_mut() {
                    let a = p.0[3] as u32;
                    if a < 255 {
                        for c in &mut p.0[..3] {
                            *c = ((*c as u32 * a + 127) / 255) as u8;
                        }
                    }
                }
                *base = Some((key.to_owned(), size, pre));
            }
            if let Some((_, _, pre)) = base {
                *canvas = Pixmap::from_raw(size.0 as usize, size.1 as usize, frame(pre, size, kind, at).into_raw());
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 40 x 40: the left half red, the right half blue, opaque.
    fn picture() -> RgbaImage {
        RgbaImage::from_fn(40, 40, |x, _| image::Rgba(if x < 20 { [255, 0, 0, 255] } else { [0, 0, 255, 255] }))
    }

    fn alpha(img: &RgbaImage, x: u32, y: u32) -> u8 {
        img.get_pixel(x, y).0[3]
    }

    /// Writes moments of every move as pictures, to look at them, and
    /// tells how long a frame takes:
    /// `VENUS_PICTURES=/some/dir VENUS_COVER_FILE=cover.jpg cargo test --release move_pictures -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn move_pictures() {
        let (Ok(dir), Ok(file)) = (std::env::var("VENUS_PICTURES"), std::env::var("VENUS_COVER_FILE")) else {
            return;
        };
        let cover = image::open(file).unwrap();
        let small = cover.resize_exact(240, 240, FilterType::Triangle).into_rgba8();
        let large = cover.resize_exact(836, 836, FilterType::Triangle).into_rgba8();
        for kind in Move::ALL {
            let moments = [0.0, 0.1, 0.2, 0.3, 0.45, 0.6, 0.8];
            let mut sheet = RgbaImage::from_pixel(250 * moments.len() as u32 + 10, 260, image::Rgba([24, 26, 32, 255]));
            for (i, t) in moments.into_iter().enumerate() {
                image::imageops::overlay(&mut sheet, &frame(&small, (240, 240), kind, t), 10 + 250 * i as i64, 10);
            }
            sheet.save(format!("{dir}/move-{}.png", kind.name())).unwrap();

            let start = Instant::now();
            for i in 0..20 {
                std::hint::black_box(frame(&large, (836, 836), kind, i as f32 / 20.0));
            }
            println!("TIMING {}: {:?} a frame of 836 x 836", kind.name(), start.elapsed() / 20);
        }
    }

    #[test]
    fn names() {
        for kind in Move::ALL {
            assert_eq!(Move::parse(kind.name()), Some(kind));
            assert_eq!(kind.step(true).step(false), kind);
            assert!(kind.period() > 0.5);
        }
        assert_eq!(Move::parse(" Record "), Some(Move::Record));
        assert_eq!(Move::parse("nothing"), None);
        assert_eq!(Move::Still.step(false), Move::Shine);
        assert_eq!(Move::Shine.step(true), Move::Still);
        assert!(Move::names().starts_with("still, record, spin"));
    }

    #[test]
    fn every_move_starts_upright() {
        let pre = picture();
        for kind in Move::ALL {
            for t in [0.0, 0.13, 0.25, 0.5, 0.77, 0.999] {
                let frame = frame(&pre, (44, 40), kind, t);
                assert_eq!(frame.dimensions(), (44, 40), "{kind:?}");
                // the canvas is wider than the picture: nothing is there
                assert_eq!(alpha(&frame, 43, 20), 0, "{kind:?} {t}");
            }
            // at the start the red half is at the left
            let first = frame(&pre, (44, 40), kind, 0.0);
            let p = first.get_pixel(12, 20).0;
            assert!(p[0] > 200 && p[2] < 40 && p[3] == 255, "{kind:?}: {p:?}");
        }
        assert_eq!(frame(&pre, (40, 40), Move::Still, 0.4), pre);
    }

    #[test]
    fn what_the_moves_do() {
        let pre = picture();
        let size = (40, 40);
        // a record is round, has a hole and turns: after half a turn
        // the blue half is at the left
        let record = frame(&pre, size, Move::Record, 0.5);
        assert_eq!((alpha(&record, 0, 0), alpha(&record, 39, 39)), (0, 0));
        assert!(alpha(&record, 20, 20) < 128);
        let p = record.get_pixel(8, 20).0;
        assert!(p[2] > 200 && p[0] < 40 && p[3] == 255, "{p:?}");

        // a coin on its edge is thin
        let edge = frame(&pre, size, Move::Spin, 0.5);
        assert_eq!((alpha(&edge, 5, 20), alpha(&edge, 34, 20)), (0, 0));
        assert!(alpha(&edge, 20, 20) > 0);

        // the back is the mirror image, in the shade
        let back = frame(&pre, size, Move::Flip, 0.5);
        let p = back.get_pixel(10, 20).0;
        assert!(p[2] > 100 && p[2] < 200 && p[0] < 30 && p[3] == 255, "{p:?}");

        // a beat is larger than the rest
        let width = |img: &RgbaImage| (0..40).filter(|x| alpha(img, *x, 20) > 128).count();
        assert!(width(&frame(&pre, size, Move::Heartbeat, 0.16)) > width(&frame(&pre, size, Move::Heartbeat, 0.7)));

        // the light crosses and is gone
        assert_ne!(frame(&pre, size, Move::Shine, 0.15), pre);
        assert_eq!(frame(&pre, size, Move::Shine, 0.6), pre);
    }
}
