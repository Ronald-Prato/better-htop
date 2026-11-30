//! Colours and field behaviour for each level.

use crate::health::Level;

pub type Rgb = [f32; 3];

const fn hex(c: u32) -> Rgb {
    [((c >> 16) & 0xff) as f32 / 255.0, ((c >> 8) & 0xff) as f32 / 255.0, (c & 0xff) as f32 / 255.0]
}

pub const INK: Rgb = hex(0xeef6f8);

#[derive(Clone, Copy)]
pub struct Theme {
    /// Particle colours, mixed in equal parts.
    pub colors: [Rgb; 3],
    /// Colour of the number that causes the level.
    pub accent: Rgb,
    pub alpha: f32,
    pub speed: f32,
    pub curl: f32,
}

/// Indexed by `Level::index()`: cold → violet → warm → red, no shared hues.
pub const THEMES: [Theme; 4] = [
    // calm
    Theme { colors: [hex(0x2de2e6), hex(0x1b9cfc), hex(0x7cf5d0)], accent: hex(0x5ff0e6), alpha: 0.08, speed: 0.9, curl: 1.3 },
    // busy
    Theme { colors: [hex(0x6d8bff), hex(0x9a6bff), hex(0xb18cff)], accent: hex(0x9aa8ff), alpha: 0.08, speed: 1.4, curl: 1.8 },
    // strained
    Theme { colors: [hex(0xff7a1a), hex(0xffb25e), hex(0xff4f6d)], accent: hex(0xffa24a), alpha: 0.085, speed: 1.15, curl: 1.6 },
    // critical
    Theme { colors: [hex(0xff2d55), hex(0xff1f8e), hex(0xff3b3b)], accent: hex(0xff4d6d), alpha: 0.085, speed: 2.0, curl: 2.6 },
];

pub fn theme(level: Level) -> &'static Theme {
    &THEMES[level.index()]
}

pub fn lerp3(a: Rgb, b: Rgb, t: f32) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}
