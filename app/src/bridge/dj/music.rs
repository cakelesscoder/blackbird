//! Small music-theory and formatting helpers for the DJ view (ported from lib/music.ts).

use slint::Color;

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Key {
    pub tonic: u8,
    pub minor: bool,
}

pub fn camelot_num(k: Key) -> u8 {
    let p = if k.minor { (k.tonic + 3) % 12 } else { k.tonic };
    (((7 * p as u32) % 12 + 7) % 12) as u8 + 1
}

pub fn camelot(k: Key) -> String {
    format!("{}{}", camelot_num(k), if k.minor { "A" } else { "B" })
}

pub fn key_name(k: Key) -> String {
    format!("{}{}", NAMES[k.tonic as usize % 12], if k.minor { "m" } else { "" })
}

/// Varispeed shifts pitch: the key heard at a playback rate, and by how many semitones.
pub fn shifted(k: Key, rate: f64) -> (Key, i32) {
    let semis = (12.0 * rate.max(0.01).log2()).round() as i32;
    (Key { tonic: (k.tonic as i32 + semis).rem_euclid(12) as u8, minor: k.minor }, semis)
}

/// "perfect" | "good" | "clash" on the Camelot wheel.
pub fn compatibility(a: Key, b: Key) -> &'static str {
    let (na, nb) = (camelot_num(a) as i32, camelot_num(b) as i32);
    if na == nb && a.minor == b.minor {
        return "perfect";
    }
    if na == nb {
        return "good";
    }
    let step = (na - nb).rem_euclid(12).min((nb - na).rem_euclid(12));
    if step == 1 && a.minor == b.minor {
        "good"
    } else {
        "clash"
    }
}

pub fn compatible_keys(k: Key) -> Vec<String> {
    let n = camelot_num(k) as i32;
    let (l, o) = if k.minor { ("A", "B") } else { ("B", "A") };
    vec![format!("{}{l}", (n + 10) % 12 + 1), format!("{n}{o}"), format!("{}{l}", n % 12 + 1)]
}

/// The key at a Camelot position.
pub fn from_camelot(n: u8, minor: bool) -> Key {
    let p = (7 * (n as i32 - 8)).rem_euclid(12);
    Key { tonic: if minor { ((p + 9) % 12) as u8 } else { p as u8 }, minor }
}

const WHEEL_HUE: [f32; 13] = [0.0, 168.0, 135.0, 95.0, 58.0, 36.0, 16.0, 350.0, 322.0, 290.0, 258.0, 225.0, 192.0];

pub fn camelot_color(n: u8, minor: bool) -> Color {
    let h = WHEEL_HUE[((n as usize).max(1) - 1) % 12 + 1];
    if minor {
        hsl(h, 0.70, 0.58)
    } else {
        hsl(h, 0.78, 0.68)
    }
}

pub fn key_color(k: Key) -> Color {
    camelot_color(camelot_num(k), k.minor)
}

pub fn hsl(h: f32, s: f32, l: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h.rem_euclid(360.0)) / 60.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    let f = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::from_rgb_u8(f(r), f(g), f(b))
}

/// Knob position (0..1, 0.5 = unity) to a gain: +6 dB at the top, −30 dB near the bottom, then off.
pub fn knob_to_gain(v: f64) -> f64 {
    if v >= 0.5 {
        10f64.powf((v - 0.5) * 2.0 * 6.0 / 20.0)
    } else if v <= 0.02 {
        0.0
    } else {
        10f64.powf((0.5 - v) * 2.0 * -30.0 / 20.0)
    }
}

pub fn gain_to_knob(g: f64) -> f64 {
    if g <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * g.log10();
    if db >= 0.0 {
        (0.5 + db / 12.0).min(1.0)
    } else {
        (0.5 + db / 60.0).max(0.0)
    }
}

pub fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn fmt_bpm(b: f64) -> String {
    format!("{:.2}", b)
}

