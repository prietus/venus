//! A small canvas of pixels for the meters: lines, arcs, bars and
//! areas with smooth edges, and the few letters and digits which the
//! scales need, drawn as strokes.  Everything is blended over what is
//! there; the canvas starts transparent, so the background of the
//! terminal shows through.

use image::{DynamicImage, RgbaImage};

/// A colour and how opaque it is, 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Paint(pub u8, pub u8, pub u8, pub f32);

impl Paint {
    pub fn alpha(self, alpha: f32) -> Paint {
        Paint(self.0, self.1, self.2, self.3 * alpha)
    }
}

pub type Point = (f32, f32);

pub struct Pixmap {
    pub w: usize,
    pub h: usize,
    /// RGBA, not premultiplied.
    data: Vec<u8>,
    /// How much of each pixel a shape covers, while it is drawn.
    cover: Vec<f32>,
}

impl Pixmap {
    pub fn new(w: usize, h: usize) -> Pixmap {
        Pixmap { w, h, data: vec![0; w * h * 4], cover: Vec::new() }
    }

    /// From pixels made elsewhere: RGBA, not premultiplied.
    pub fn from_raw(w: usize, h: usize, mut data: Vec<u8>) -> Pixmap {
        data.resize(w * h * 4, 0);
        Pixmap { w, h, data, cover: Vec::new() }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn into_image(self) -> DynamicImage {
        DynamicImage::ImageRgba8(RgbaImage::from_raw(self.w as u32, self.h as u32, self.data).expect("the size of the canvas"))
    }

    /// For a terminal which knows no translucent pixels: what is
    /// nearly transparent becomes transparent and the rest opaque, over
    /// this background.
    pub fn flatten(&mut self, ground: [u8; 3]) {
        for p in self.data.as_chunks_mut::<4>().0 {
            let a = p[3] as f32 / 255.0;
            if a < 0.2 {
                *p = [0, 0, 0, 0];
                continue;
            }
            for i in 0..3 {
                p[i] = (p[i] as f32 * a + ground[i] as f32 * (1.0 - a)).round() as u8;
            }
            p[3] = 255;
        }
    }

    /// Blends another canvas of the same size over this one.
    #[cfg(test)]
    pub fn paste(&mut self, over: &Pixmap) {
        assert_eq!((self.w, self.h), (over.w, over.h));
        for y in 0..self.h {
            for x in 0..self.w {
                let p = &over.data[(y * self.w + x) * 4..(y * self.w + x) * 4 + 4];
                self.blend(x, y, Paint(p[0], p[1], p[2], p[3] as f32 / 255.0), 1.0);
            }
        }
    }

    /// Blends a colour over a pixel which the shape covers this much.
    fn blend(&mut self, x: usize, y: usize, paint: Paint, coverage: f32) {
        let sa = (paint.3 * coverage).clamp(0.0, 1.0);
        if sa <= 0.003 {
            return;
        }
        let p = &mut self.data[(y * self.w + x) * 4..(y * self.w + x) * 4 + 4];
        let da = p[3] as f32 / 255.0;
        let out = sa + da * (1.0 - sa);
        for (i, s) in [paint.0, paint.1, paint.2].into_iter().enumerate() {
            let c = (s as f32 * sa + p[i] as f32 * da * (1.0 - sa)) / out;
            p[i] = c.round().clamp(0.0, 255.0) as u8;
        }
        p[3] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    /// The pixels which a box touches.
    fn span(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<(usize, usize, usize, usize)> {
        let left = x0.floor().max(0.0) as usize;
        let top = y0.floor().max(0.0) as usize;
        let right = (x1.ceil().max(0.0) as usize).min(self.w);
        let bottom = (y1.ceil().max(0.0) as usize).min(self.h);
        (left < right && top < bottom).then_some((left, top, right, bottom))
    }

    /// Fills a shape which is given by its distance to each point:
    /// negative inside.
    fn shape(&mut self, bounds: (f32, f32, f32, f32), paint: Paint, distance: impl Fn(f32, f32) -> f32) {
        let Some((left, top, right, bottom)) = self.span(bounds.0 - 1.0, bounds.1 - 1.0, bounds.2 + 1.0, bounds.3 + 1.0) else {
            return;
        };
        for y in top..bottom {
            for x in left..right {
                let coverage = (0.5 - distance(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend(x, y, paint, coverage);
                }
            }
        }
    }

    /// A rectangle with round corners.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, paint: Paint) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(w / 2.0).min(h / 2.0).max(0.0);
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0, w / 2.0 - r, h / 2.0 - r);
        self.shape((x, y, x + w, y + h), paint, |px, py| {
            let (dx, dy) = ((px - cx).abs() - hw, (py - cy).abs() - hh);
            dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r
        });
    }

    /// A column which stands on `y + h`: round at its top only.
    pub fn column(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, paint: Paint) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(w / 2.0).min(h).max(0.0);
        // a box with round corners which reaches below the foot, cut there
        let (cx, cy, hw, hh) = (x + w / 2.0, y + h / 2.0 + r, w / 2.0 - r, h / 2.0);
        let foot = y + h;
        self.shape((x, y, x + w, foot), paint, |px, py| {
            let (dx, dy) = ((px - cx).abs() - hw, (py - cy).abs() - hh);
            (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r).max(py - foot)
        });
    }

    /// A bar which lies with its foot at `x`: round at its right end only.
    pub fn bar(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, paint: Paint) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = radius.min(h / 2.0).min(w).max(0.0);
        let (cx, cy, hw, hh) = (x + w / 2.0 - r, y + h / 2.0, w / 2.0, h / 2.0 - r);
        self.shape((x, y, x + w, y + h), paint, |px, py| {
            let (dx, dy) = ((px - cx).abs() - hw, (py - cy).abs() - hh);
            (dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r).max(x - px)
        });
    }

    pub fn disc(&mut self, center: Point, radius: f32, paint: Paint) {
        let (cx, cy) = center;
        self.shape((cx - radius, cy - radius, cx + radius, cy + radius), paint, |px, py| (px - cx).hypot(py - cy) - radius);
    }

    /// A line through these points, with round ends and joints.
    pub fn stroke(&mut self, points: &[Point], width: f32, paint: Paint) {
        if points.is_empty() {
            return;
        }
        let half = width / 2.0;
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for &(x, y) in points {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
        let Some((left, top, right, bottom)) = self.span(x0 - half - 1.0, y0 - half - 1.0, x1 + half + 1.0, y1 + half + 1.0) else {
            return;
        };

        // each pixel takes the most that any piece covers of it, or
        // the joints of a translucent line would be darker
        let (bw, bh) = (right - left, bottom - top);
        let mut cover = std::mem::take(&mut self.cover);
        cover.clear();
        cover.resize(bw * bh, 0.0);

        let single = [points[0], points[0]];
        let pieces: &[Point] = if points.len() == 1 { &single } else { points };
        for pair in pieces.windows(2) {
            let ((ax, ay), (bx, by)) = (pair[0], pair[1]);
            let (dx, dy) = (bx - ax, by - ay);
            let len2 = dx * dx + dy * dy;
            let px0 = ((ax.min(bx) - half - 1.0).floor().max(left as f32)) as usize;
            let py0 = ((ay.min(by) - half - 1.0).floor().max(top as f32)) as usize;
            let px1 = ((ax.max(bx) + half + 1.0).ceil().max(0.0) as usize).min(right);
            let py1 = ((ay.max(by) + half + 1.0).ceil().max(0.0) as usize).min(bottom);
            for y in py0..py1 {
                for x in px0..px1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let t = if len2 > 0.0 { (((px - ax) * dx + (py - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
                    let d = (px - ax - t * dx).hypot(py - ay - t * dy);
                    let c = (half + 0.5 - d).clamp(0.0, 1.0);
                    let slot = &mut cover[(y - top) * bw + (x - left)];
                    if c > *slot {
                        *slot = c;
                    }
                }
            }
        }

        for y in 0..bh {
            for x in 0..bw {
                let c = cover[y * bw + x];
                if c > 0.0 {
                    self.blend(left + x, top + y, paint, c);
                }
            }
        }
        self.cover = cover;
    }

    pub fn line(&mut self, a: Point, b: Point, width: f32, paint: Paint) {
        self.stroke(&[a, b], width, paint);
    }

    /// Fills from a curve down to `floor`: `tops[i]` is where the
    /// curve is in the pixel column `x0 + i`.
    pub fn area(&mut self, x0: usize, tops: &[f32], floor: f32, paint: Paint) {
        self.fading_area(x0, tops, (0.0, floor), paint, 1.0);
    }

    /// The same, growing fainter on the way down: the paint is as it
    /// is at `ceiling` and has `faded` of its alpha at `floor`.
    pub fn fading_area(&mut self, x0: usize, tops: &[f32], (ceiling, floor): (f32, f32), paint: Paint, faded: f32) {
        let shades: Vec<Paint> = (0..self.h)
            .map(|y| {
                let down = if floor > ceiling { ((y as f32 + 0.5 - ceiling) / (floor - ceiling)).clamp(0.0, 1.0) } else { 0.0 };
                paint.alpha(1.0 + (faded - 1.0) * down)
            })
            .collect();
        for (i, top) in tops.iter().enumerate() {
            let x = x0 + i;
            if x >= self.w {
                break;
            }
            let first = top.floor().max(0.0) as usize;
            let last = (floor.ceil().max(0.0) as usize).min(self.h);
            for (y, shade) in shades.iter().enumerate().take(last).skip(first) {
                let coverage = (y as f32 + 1.0 - top).clamp(0.0, 1.0) * (floor - y as f32).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    self.blend(x, y, *shade, coverage);
                }
            }
        }
    }

    /// Text of this height with its middle at `center`.
    pub fn text(&mut self, center: Point, height: f32, text: &str, paint: Paint) {
        let advance = height * 0.74;
        let wide = advance * text.chars().count() as f32 - height * 0.14;
        let (mut x, top) = (center.0 - wide / 2.0, center.1 - height / 2.0);
        let width = (height * 0.13).max(1.0);
        for ch in text.chars() {
            for stroke in glyph(ch) {
                let points: Vec<Point> = stroke.iter().map(|(gx, gy)| (x + gx * height, top + gy * height)).collect();
                self.stroke(&points, width, paint);
            }
            x += advance;
        }
    }
}

/// The points of an arc around `center`, for [`Pixmap::stroke`];
/// angles as on a clock: 0 is up, positive to the right.
pub fn arc(center: Point, radius: f32, from: f32, to: f32) -> Vec<Point> {
    let steps = (((to - from).abs() * radius / 3.0).ceil() as usize).clamp(2, 400);
    (0..=steps)
        .map(|i| {
            let a = from + (to - from) * i as f32 / steps as f32;
            (center.0 + radius * a.sin(), center.1 - radius * a.cos())
        })
        .collect()
}

fn oval(cx: f32, cy: f32, rx: f32, ry: f32) -> Vec<Point> {
    (0..=14)
        .map(|i| {
            let a = i as f32 / 14.0 * std::f32::consts::TAU;
            (cx + rx * a.sin(), cy - ry * a.cos())
        })
        .collect()
}

/// The strokes of a character in a box 0.6 wide and 1 tall.
fn glyph(ch: char) -> Vec<Vec<Point>> {
    match ch {
        '0' => vec![oval(0.3, 0.5, 0.25, 0.5)],
        '1' => vec![vec![(0.12, 0.22), (0.36, 0.0), (0.36, 1.0)]],
        '2' => vec![vec![(0.04, 0.22), (0.12, 0.06), (0.3, 0.0), (0.48, 0.06), (0.55, 0.24), (0.48, 0.44), (0.04, 1.0), (0.58, 1.0)]],
        '3' => vec![vec![
            (0.05, 0.1),
            (0.28, 0.0),
            (0.5, 0.08),
            (0.54, 0.26),
            (0.44, 0.42),
            (0.24, 0.48),
            (0.46, 0.54),
            (0.57, 0.72),
            (0.5, 0.92),
            (0.28, 1.0),
            (0.04, 0.9),
        ]],
        '4' => vec![vec![(0.44, 1.0), (0.44, 0.0), (0.02, 0.7), (0.6, 0.7)]],
        '5' => vec![vec![(0.54, 0.0), (0.12, 0.0), (0.07, 0.44), (0.28, 0.37), (0.48, 0.44), (0.57, 0.66), (0.5, 0.9), (0.28, 1.0), (0.05, 0.9)]],
        '6' => vec![vec![
            (0.5, 0.05),
            (0.3, 0.0),
            (0.12, 0.15),
            (0.05, 0.5),
            (0.08, 0.82),
            (0.28, 1.0),
            (0.48, 0.9),
            (0.55, 0.7),
            (0.46, 0.5),
            (0.28, 0.44),
            (0.08, 0.6),
        ]],
        '7' => vec![vec![(0.03, 0.0), (0.58, 0.0), (0.24, 1.0)]],
        '8' => vec![oval(0.3, 0.25, 0.2, 0.25), oval(0.3, 0.75, 0.25, 0.25)],
        '9' => vec![vec![
            (0.1, 0.95),
            (0.3, 1.0),
            (0.48, 0.85),
            (0.55, 0.5),
            (0.52, 0.18),
            (0.32, 0.0),
            (0.12, 0.1),
            (0.05, 0.3),
            (0.14, 0.5),
            (0.32, 0.56),
            (0.52, 0.4),
        ]],
        'V' => vec![vec![(0.0, 0.0), (0.3, 1.0), (0.6, 0.0)]],
        'U' => vec![vec![(0.04, 0.0), (0.04, 0.7), (0.14, 0.93), (0.3, 1.0), (0.46, 0.93), (0.56, 0.7), (0.56, 0.0)]],
        'L' => vec![vec![(0.08, 0.0), (0.08, 1.0), (0.56, 1.0)]],
        'R' => vec![
            vec![(0.06, 1.0), (0.06, 0.0), (0.38, 0.0), (0.54, 0.1), (0.56, 0.28), (0.5, 0.44), (0.36, 0.5), (0.06, 0.5)],
            vec![(0.32, 0.5), (0.58, 1.0)],
        ],
        'k' => vec![vec![(0.08, 0.0), (0.08, 1.0)], vec![(0.5, 0.38), (0.08, 0.74)], vec![(0.24, 0.6), (0.54, 1.0)]],
        '-' => vec![vec![(0.1, 0.55), (0.5, 0.55)]],
        '+' => vec![vec![(0.08, 0.55), (0.52, 0.55)], vec![(0.3, 0.33), (0.3, 0.77)]],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(p: &Pixmap, x: usize, y: usize) -> u8 {
        p.bytes()[(y * p.w + x) * 4 + 3]
    }

    #[test]
    fn shapes() {
        let mut p = Pixmap::new(40, 20);
        assert!(p.bytes().iter().all(|b| *b == 0));

        let red = Paint(255, 0, 0, 1.0);
        p.round_rect(10.0, 5.0, 20.0, 10.0, 3.0, red);
        assert_eq!(&p.bytes()[(10 * 40 + 20) * 4..(10 * 40 + 20) * 4 + 4], &[255, 0, 0, 255]);
        // outside, and the corner which was rounded off
        assert_eq!(alpha(&p, 5, 10), 0);
        assert!(alpha(&p, 10, 5) < 128);

        // a translucent colour over an opaque one
        p.round_rect(10.0, 5.0, 20.0, 10.0, 0.0, Paint(0, 0, 255, 0.5));
        let mid = &p.bytes()[(10 * 40 + 20) * 4..(10 * 40 + 20) * 4 + 4];
        assert!(mid[0] > 120 && mid[0] < 135 && mid[2] > 120 && mid[2] < 135 && mid[3] == 255, "{mid:?}");
    }

    #[test]
    fn strokes() {
        let mut p = Pixmap::new(30, 30);
        let ink = Paint(255, 255, 255, 0.5);
        // a joint is not darker than the rest of a translucent line
        p.stroke(&[(5.0, 15.0), (15.0, 15.0), (25.0, 15.0)], 4.0, ink);
        assert_eq!(alpha(&p, 10, 15), alpha(&p, 15, 15));
        assert_eq!(alpha(&p, 15, 5), 0);

        // nothing outside the canvas is touched, and nothing panics
        p.stroke(&[(-50.0, -50.0), (80.0, 90.0)], 3.0, ink);
        p.line((10.0, 10.0), (10.0, 10.0), 2.0, ink);
        p.disc((29.5, 29.5), 9.0, ink);
        p.text((15.0, 15.0), 9.0, "VU 20 357", ink);
        p.area(25, &[3.0; 20], 28.0, ink);
        assert_eq!(p.bytes().len(), 30 * 30 * 4);
    }

    #[test]
    fn flat() {
        let mut p = Pixmap::new(3, 1);
        p.round_rect(0.0, 0.0, 1.0, 1.0, 0.0, Paint(200, 100, 0, 0.5));
        p.round_rect(1.0, 0.0, 1.0, 1.0, 0.0, Paint(200, 100, 0, 0.1));
        p.flatten([0, 0, 100]);
        assert_eq!(p.bytes(), &[100, 50, 50, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn arcs() {
        let points = arc((50.0, 50.0), 40.0, -0.5, 0.5);
        assert!(points.len() >= 3);
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!((first.0 + last.0 - 100.0).abs() < 0.01 && (first.1 - last.1).abs() < 0.01);
        // the middle of the arc is straight up
        let top = points[points.len() / 2];
        assert!((top.0 - 50.0).abs() < 0.01 && (top.1 - 10.0).abs() < 0.01);
    }
}
