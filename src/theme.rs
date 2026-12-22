//! The colours.  Without a theme venus has those of the terminal and
//! no background of its own; a theme brings its own, dark or light.
//!
//! The palettes are those of Gruvbox, Nord, Tokyo Night, Catppuccin,
//! Solarized and Rosé Pine.

use std::sync::atomic::{AtomicUsize, Ordering};

use ratatui::style::{Color, Style};

use crate::gfx::Paint;

/// A colour as it is written, e.g. `0x282828`.
type Rgb = u32;

pub struct Palette {
    pub ground: Rgb,
    pub text: Rgb,
    /// What matters less, and the lines.
    pub faint: Rgb,
    pub accent: Rgb,
    /// Better than a CD; a warning.
    pub yellow: Rgb,
    pub red: Rgb,
    pub green: Rgb,
    /// A favorite.
    pub heart: Rgb,
    /// The parts of a whole in a chart: they differ also for eyes
    /// which mix up red and green.
    pub series: [Rgb; 4],
}

pub struct Theme {
    pub name: &'static str,
    /// None: the colours of the terminal.
    palette: Option<Palette>,
}

pub static THEMES: [Theme; 9] = [
    Theme { name: "terminal", palette: None },
    Theme {
        name: "gruvbox-dark",
        palette: Some(Palette {
            ground: 0x282828,
            text: 0xebdbb2,
            faint: 0x928374,
            accent: 0x8ec07c,
            yellow: 0xfabd2f,
            red: 0xfb4934,
            green: 0xb8bb26,
            heart: 0xd3869b,
            series: [0x83a598, 0xfe8019, 0x8ec07c, 0xfabd2f],
        }),
    },
    Theme {
        name: "nord",
        palette: Some(Palette {
            ground: 0x2e3440,
            text: 0xd8dee9,
            faint: 0x7b88a1,
            accent: 0x88c0d0,
            yellow: 0xebcb8b,
            red: 0xbf616a,
            green: 0xa3be8c,
            heart: 0xb48ead,
            series: [0x81a1c1, 0xd08770, 0x8fbcbb, 0xebcb8b],
        }),
    },
    Theme {
        name: "tokyo-night",
        palette: Some(Palette {
            ground: 0x1a1b26,
            text: 0xc0caf5,
            faint: 0x737aa2,
            accent: 0x7aa2f7,
            yellow: 0xe0af68,
            red: 0xdb4b4b,
            green: 0x9ece6a,
            heart: 0xf7768e,
            series: [0x7aa2f7, 0xff9e64, 0x73daca, 0xe0af68],
        }),
    },
    Theme {
        name: "catppuccin-mocha",
        palette: Some(Palette {
            ground: 0x1e1e2e,
            text: 0xcdd6f4,
            faint: 0x7f849c,
            accent: 0xcba6f7,
            yellow: 0xf9e2af,
            red: 0xf38ba8,
            green: 0xa6e3a1,
            heart: 0xf5c2e7,
            series: [0x89b4fa, 0xfab387, 0x94e2d5, 0xf9e2af],
        }),
    },
    Theme {
        name: "gruvbox-light",
        palette: Some(Palette {
            ground: 0xfbf1c7,
            text: 0x3c3836,
            faint: 0x7c6f64,
            accent: 0x427b58,
            yellow: 0xb57614,
            red: 0x9d0006,
            green: 0x79740e,
            heart: 0x8f3f71,
            series: [0x076678, 0xaf3a03, 0x427b58, 0xb57614],
        }),
    },
    Theme {
        name: "solarized-light",
        palette: Some(Palette {
            // darker than Solarized has its text, which is hard to read
            ground: 0xfdf6e3,
            text: 0x073642,
            faint: 0x657b83,
            accent: 0x268bd2,
            yellow: 0xb58900,
            red: 0xdc322f,
            green: 0x859900,
            heart: 0xd33682,
            series: [0x268bd2, 0xcb4b16, 0x2aa198, 0xb58900],
        }),
    },
    Theme {
        name: "catppuccin-latte",
        palette: Some(Palette {
            ground: 0xeff1f5,
            text: 0x4c4f69,
            faint: 0x7c7f93,
            accent: 0x8839ef,
            yellow: 0xdf8e1d,
            red: 0xd20f39,
            green: 0x40a02b,
            heart: 0xea76cb,
            series: [0x1e66f5, 0xfe640b, 0x179299, 0xdf8e1d],
        }),
    },
    Theme {
        name: "rose-pine-dawn",
        palette: Some(Palette {
            ground: 0xfaf4ed,
            text: 0x575279,
            faint: 0x797593,
            accent: 0x286983,
            yellow: 0xea9d34,
            red: 0xb4637a,
            green: 0x56949f,
            heart: 0xd7827e,
            series: [0x286983, 0xd7827e, 0x56949f, 0xea9d34],
        }),
    },
];

/// The theme in use: its place in [`THEMES`].
static CURRENT: AtomicUsize = AtomicUsize::new(0);

pub fn current() -> &'static Theme {
    &THEMES[index()]
}

pub fn index() -> usize {
    CURRENT.load(Ordering::Relaxed) % THEMES.len()
}

/// Takes the theme with this name; `false` if there is none.
pub fn choose(name: &str) -> bool {
    let wanted = name.trim().to_lowercase().replace([' ', '_'], "-");
    match THEMES.iter().position(|theme| theme.name == wanted) {
        Some(i) => {
            CURRENT.store(i, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// Takes the next theme, or the one before, and returns it.
pub fn step(forward: bool) -> &'static Theme {
    let n = THEMES.len();
    CURRENT.store((index() + if forward { 1 } else { n - 1 }) % n, Ordering::Relaxed);
    current()
}

/// For the tests which write pictures to look at: with VENUS_THEME,
/// the theme to draw them in; its name, its background, and whether
/// that is light.
#[cfg(test)]
pub fn for_pictures() -> Option<(&'static str, [u8; 3], bool)> {
    let name = std::env::var("VENUS_THEME").ok()?;
    assert!(choose(&name), "unknown theme {name}");
    let ground = current().ground()?;
    Some((current().name, ground, ground.iter().map(|v| *v as u32).sum::<u32>() > 3 * 140))
}

/// The names of all themes, for a message.
pub fn names() -> String {
    THEMES.iter().map(|theme| theme.name).collect::<Vec<_>>().join(", ")
}

const fn parts(c: Rgb) -> (u8, u8, u8) {
    ((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn color(c: Rgb) -> Color {
    let (r, g, b) = parts(c);
    Color::Rgb(r, g, b)
}

/// Between two colours: 0 is the first one, 1 the other.
pub fn mix(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let at = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t.clamp(0.0, 1.0)).round() as u8;
    (at(a.0, b.0), at(a.1, b.1), at(a.2, b.2))
}

impl Theme {
    /// A colour of the theme, or that of the terminal which stands for it.
    fn pick(&self, of: fn(&Palette) -> Rgb, terminal: Color) -> Color {
        self.palette.as_ref().map_or(terminal, |p| color(of(p)))
    }

    /// The same for what is drawn with pixels; `None` without a theme.
    pub fn rgb(&self, of: fn(&Palette) -> Rgb) -> Option<(u8, u8, u8)> {
        self.palette.as_ref().map(|p| parts(of(p)))
    }

    pub fn paint(&self, of: fn(&Palette) -> Rgb) -> Option<Paint> {
        self.rgb(of).map(|(r, g, b)| Paint(r, g, b, 1.0))
    }

    /// Its background, if it has one of its own.
    pub fn ground(&self) -> Option<[u8; 3]> {
        self.rgb(|p| p.ground).map(|(r, g, b)| [r, g, b])
    }

    /// What every cell of the screen starts with.
    pub fn base(&self) -> Option<Style> {
        self.palette.as_ref().map(|p| Style::new().fg(color(p.text)).bg(color(p.ground)))
    }

    pub fn accent(&self) -> Color {
        self.pick(|p| p.accent, Color::Cyan)
    }

    pub fn faint(&self) -> Color {
        self.pick(|p| p.faint, Color::DarkGray)
    }

    pub fn yellow(&self) -> Color {
        self.pick(|p| p.yellow, Color::Yellow)
    }

    pub fn red(&self) -> Color {
        self.pick(|p| p.red, Color::Red)
    }

    pub fn green(&self) -> Color {
        self.pick(|p| p.green, Color::Green)
    }

    pub fn heart(&self) -> Color {
        self.pick(|p| p.heart, Color::LightRed)
    }

    /// Text on the accent as a background.
    pub fn on_accent(&self) -> Color {
        self.pick(|p| p.ground, Color::Black)
    }

    /// A part of a whole in a chart.
    pub fn series(&self, i: usize) -> Option<(u8, u8, u8)> {
        self.palette.as_ref().map(|p| p.series.get(i).map_or(parts(p.faint), |c| parts(*c)))
    }
}

pub fn accent() -> Color {
    current().accent()
}

pub fn faint() -> Color {
    current().faint()
}

pub fn yellow() -> Color {
    current().yellow()
}

pub fn red() -> Color {
    current().red()
}

pub fn green() -> Color {
    current().green()
}

pub fn heart() -> Color {
    current().heart()
}

pub fn on_accent() -> Color {
    current().on_accent()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How far apart two colours are for the eye, 1 to 21 (WCAG).
    fn contrast(a: (u8, u8, u8), b: (u8, u8, u8)) -> f32 {
        let light = |c: (u8, u8, u8)| {
            let part = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(c.0) + 0.7152 * part(c.1) + 0.0722 * part(c.2)
        };
        let (x, y) = (light(a), light(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn the_terminal_keeps_its_colours() {
        let terminal = &THEMES[0];
        assert_eq!(terminal.name, "terminal");
        assert!(terminal.base().is_none() && terminal.ground().is_none() && terminal.series(0).is_none());
        assert_eq!((terminal.accent(), terminal.faint(), terminal.on_accent()), (Color::Cyan, Color::DarkGray, Color::Black));
        assert_eq!(THEMES[1].accent(), Color::Rgb(0x8e, 0xc0, 0x7c));
        assert_eq!(THEMES[1].ground(), Some([0x28, 0x28, 0x28]));
        assert_eq!(mix((0, 0, 0), (200, 100, 50), 0.5), (100, 50, 25));
    }

    #[test]
    fn every_theme_can_be_read() {
        let themes = THEMES.iter().filter_map(|theme| theme.palette.as_ref().map(|p| (theme.name, p)));
        let (mut dark, mut light) = (0, 0);
        for (name, p) in themes {
            let ground = parts(p.ground);
            let on = |c: Rgb| contrast(parts(c), ground);
            if on(0xffffff) > on(0x000000) { dark += 1 } else { light += 1 }
            assert!(on(p.text) >= 4.5, "{name}: text {}", on(p.text));
            assert!(on(p.faint) >= 3.0, "{name}: faint {}", on(p.faint));
            assert!(on(p.accent) >= 3.0, "{name}: accent {}", on(p.accent));
            for (what, c) in [("yellow", p.yellow), ("red", p.red), ("green", p.green), ("heart", p.heart)] {
                assert!(on(c) >= 2.0, "{name}: {what} {}", on(c));
            }
            // the tab which is open: the background on the accent
            assert!(on(p.faint) < on(p.text), "{name}: faint is not fainter");
        }
        assert!(dark >= 4 && light >= 4);
    }

    #[test]
    fn names_of_themes() {
        assert!(names().starts_with("terminal, gruvbox-dark, "));
        let mut seen = std::collections::HashSet::new();
        assert!(THEMES.iter().all(|theme| seen.insert(theme.name) && theme.name == theme.name.to_lowercase() && !theme.name.contains(' ')));
    }
}
