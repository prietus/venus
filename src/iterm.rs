//! Images for the protocol of iTerm2, sharp also on a screen where a
//! point is two pixels.
//!
//! iTerm2 tells the size of a cell in points, so an image with as
//! many pixels as that is drawn with half of those which the screen
//! has, and looks blurred.  Here the image has twice as many, and the
//! terminal is told how many cells it fills instead of how many
//! pixels it has, which is right whatever a point is.

use std::fmt::Write;
use std::io::Cursor;

use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageFormat, RgbaImage};
use ratatui::layout::Size;
use ratatui_image::protocol::Protocol;
use ratatui_image::protocol::iterm2::Iterm2;

/// How many pixels of the image there are to a point.
pub const SCALE: u32 = 2;

/// An image which fills these cells, however many pixels it has.
pub fn protocol(image: &DynamicImage, size: Size, tmux: bool) -> Option<Protocol> {
    let mut png = Vec::new();
    image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).ok()?;

    let (start, escape, end) = if tmux { ("\x1bPtmux;", "\x1b\x1b", "\x1b\\") } else { ("", "\x1b", "") };
    let mut data = String::with_capacity(png.len().div_ceil(3) * 4 + 256);
    data.push_str(start);
    // what was in these cells goes first: the image may be translucent
    if size.height == 1 {
        write!(data, "{escape}[{}X", size.width).unwrap();
    } else {
        for _ in 0..size.height {
            write!(data, "{escape}[{}X{escape}[1B", size.width).unwrap();
        }
        write!(data, "{escape}[{}A", size.height).unwrap();
    }
    write!(data, "{escape}]1337;File=inline=1;size={};width={};height={};preserveAspectRatio=0;doNotMoveCursor=1:", png.len(), size.width, size.height).unwrap();
    base64(&png, &mut data);
    data.push('\x07');
    data.push_str(end);
    Some(Protocol::ITerm2(Iterm2 { data, size, is_tmux: tmux }))
}

/// A cover as large as fits into these cells, in their top left;
/// `font` is the size of a cell as the terminal tells it.
pub fn cover(image: &DynamicImage, cols: u16, rows: u16, font: (u16, u16), tmux: bool) -> Option<Protocol> {
    let (cw, ch) = (font.0.max(1) as u32 * SCALE, font.1.max(1) as u32 * SCALE);
    let fitted = image.resize(cols as u32 * cw, rows as u32 * ch, FilterType::Triangle);
    // the cells which it touches, the rest of them transparent
    let size = Size::new((fitted.width().div_ceil(cw) as u16).clamp(1, cols), (fitted.height().div_ceil(ch) as u16).clamp(1, rows));
    let mut canvas = RgbaImage::new(size.width as u32 * cw, size.height as u32 * ch);
    imageops::overlay(&mut canvas, &fitted.to_rgba8(), 0, 0);
    protocol(&DynamicImage::ImageRgba8(canvas), size, tmux)
}

fn base64(bytes: &[u8], out: &mut String) {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(DIGITS[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits() {
        for (plain, coded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            let mut out = String::new();
            base64(plain.as_bytes(), &mut out);
            assert_eq!(out, coded);
        }
        let mut out = String::new();
        base64(&[0xfb, 0xff, 0xfe], &mut out);
        assert_eq!(out, "+//+");
    }

    #[test]
    fn cells() {
        // a wide image into a box of 20 x 10 cells of 10 x 20 points:
        // all its width, and as many rows as it needs
        let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(400, 100, image::Rgba([200, 10, 10, 255])));
        let Some(Protocol::ITerm2(shown)) = cover(&image, 20, 10, (10, 20), false) else {
            panic!("no image");
        };
        assert_eq!(shown.size, Size::new(20, 3));
        assert!(shown.data.contains(";width=20;height=3;preserveAspectRatio=0;"), "{}", &shown.data[..200]);
        assert!(shown.data.ends_with('\x07'));

        // the image itself has two pixels to the point
        let coded = shown.data.rsplit_once(':').unwrap().1.trim_end_matches('\x07');
        assert!(coded.starts_with("iVBORw0KGgo"));
        let png = image::load_from_memory(&decode(coded)).unwrap();
        assert_eq!((png.width(), png.height()), (400, 120));

        // inside tmux it is wrapped, with its escapes doubled
        let Some(Protocol::ITerm2(wrapped)) = protocol(&image, Size::new(4, 1), true) else {
            panic!("no image");
        };
        assert!(wrapped.data.starts_with("\x1bPtmux;\x1b\x1b[4X\x1b\x1b]1337;File=inline=1;"));
        assert!(wrapped.data.ends_with("\x07\x1b\\"));
    }

    fn decode(coded: &str) -> Vec<u8> {
        let value = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            _ => 63,
        };
        let mut out = Vec::new();
        for chunk in coded.as_bytes().chunks(4) {
            let pad = chunk.iter().filter(|c| **c == b'=').count();
            let n = chunk.iter().fold(0u32, |n, c| n << 6 | if *c == b'=' { 0 } else { value(*c) as u32 });
            out.extend_from_slice(&n.to_be_bytes()[1..4 - pad]);
        }
        out
    }
}
