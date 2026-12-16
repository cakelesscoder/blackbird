//! Waveform pictures for the DJ view, drawn once (per track, zoom, size) and then only moved.
//!
//! Each is an alpha mask (white with alpha) that Slint tints with `colorize`, so theme changes
//! need no redraw. The analysis waveform is 4 bytes per bin: [peak, low, mid, high], at
//! `WAVE_BINS_PER_SEC` bins a second.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

pub const BINS_PER_SEC: f64 = 100.0;

fn mask(w: u32, h: u32) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut b = SharedPixelBuffer::<Rgba8Pixel>::new(w.max(1), h.max(1));
    for p in b.make_mut_slice() {
        *p = Rgba8Pixel { r: 255, g: 255, b: 255, a: 0 };
    }
    b
}

#[inline]
fn over(a: u8, b: u8) -> u8 {
    // Alpha of b drawn over a.
    let (a, b) = (a as u32, b as u32);
    (a + b - a * b / 255).min(255) as u8
}

/// Max of each band over bins [b0, b1).
fn bands(bytes: &[u8], b0: usize, b1: usize) -> [u8; 4] {
    let mut m = [0u8; 4];
    for k in b0..b1 {
        let i = k * 4;
        for j in 0..4 {
            m[j] = m[j].max(bytes[i + j]);
        }
    }
    m
}

pub struct Grid {
    pub bpm: f64,
    pub offset: f64,
}

/// The scrolling waveform strip: `secs` seconds from `start` over `w` × `h` pixels. Returns
/// (lows mask, mids + highs + beat grid mask).
pub fn strip(bytes: &[u8], start: f64, secs: f64, w: u32, h: u32, grid: Option<&Grid>, px: f32) -> (Image, Image) {
    let mut low = mask(w, h);
    let mut hi = mask(w, h);
    let n = bytes.len() / 4;
    let (wu, hu) = (w as usize, h as usize);
    let mid = h as f32 / 2.0;
    let spp = secs / w as f64;
    {
        let lo_s = low.make_mut_slice();
        let hi_s = hi.make_mut_slice();
        for x in 0..wu {
            let t = start + x as f64 * spp;
            if t < 0.0 {
                continue;
            }
            let b0 = (t * BINS_PER_SEC) as usize;
            if b0 >= n {
                break;
            }
            let b1 = (((t + spp) * BINS_PER_SEC) as usize).max(b0 + 1).min(n);
            let m = bands(bytes, b0, b1);
            let hl = m[1] as f32 / 255.0 * mid * 0.95;
            let hm = m[2] as f32 / 255.0 * mid * 0.75;
            let hh = m[3] as f32 / 255.0 * mid * 0.55;
            for y in 0..hu {
                let d = (y as f32 + 0.5 - mid).abs();
                if d <= hl {
                    lo_s[y * wu + x].a = 255;
                }
                let mut a = 0u8;
                if d <= hm {
                    a = 115;
                }
                if d <= hh {
                    a = over(a, 217);
                }
                if a > 0 {
                    hi_s[y * wu + x].a = a;
                }
            }
        }
        // Beat grid: downbeats full height, other beats as ticks at the top and bottom.
        if let Some(g) = grid.filter(|g| g.bpm > 0.0) {
            let period = 60.0 / g.bpm;
            let first = ((start - g.offset) / period).ceil() as i64;
            let lw = px.round().max(1.0) as usize;
            let tick = (h as f32 * 0.12).round() as usize;
            let mut k = first;
            loop {
                let t = g.offset + k as f64 * period;
                let x = ((t - start) / spp).round();
                if x >= w as f64 {
                    break;
                }
                if x >= 0.0 {
                    let down = k.rem_euclid(4) == 0;
                    let alpha = if down { 178 } else { 90 };
                    for dx in 0..lw {
                        let xx = x as usize + dx;
                        if xx >= wu {
                            break;
                        }
                        for y in 0..hu {
                            if down || y < tick || y >= hu - tick {
                                let p = &mut hi_s[y * wu + xx];
                                p.a = over(p.a, alpha);
                            }
                        }
                    }
                }
                k += 1;
            }
        }
    }
    (Image::from_rgba8(low), Image::from_rgba8(hi))
}

/// The whole track's peaks, `w` × `h`, mapped by time (while loading, the waveform covers only
/// the first part of the track).
pub fn overview(bytes: &[u8], duration: f64, w: u32, h: u32) -> Image {
    let mut img = mask(w, h);
    let n = bytes.len() / 4;
    if n == 0 {
        return Image::from_rgba8(img);
    }
    let total = (n as f64).max(duration * BINS_PER_SEC);
    let (wu, hu) = (w as usize, h as usize);
    let s = img.make_mut_slice();
    for x in 0..wu {
        let a = (x as f64 / w as f64 * total) as usize;
        if a >= n {
            break;
        }
        let b = (((x + 1) as f64 / w as f64 * total) as usize).max(a + 1).min(n);
        let p = bands(bytes, a, b)[0];
        let hh = p as f32 / 255.0 * h as f32 * 0.9;
        let y0 = ((h as f32 - hh) / 2.0).round() as usize;
        let y1 = ((h as f32 + hh) / 2.0).round() as usize;
        for y in y0..y1.min(hu) {
            s[y * wu + x].a = 255;
        }
    }
    Image::from_rgba8(img)
}

/// A lane of the simple mixer's timeline: peaks for `secs` seconds from `start`, and the bar
/// lines as a second mask.
pub fn lane(bytes: &[u8], start: f64, secs: f64, w: u32, h: u32, grid: Option<&Grid>, px: f32) -> (Image, Image) {
    let mut img = mask(w, h);
    let mut lines = mask(w, h);
    let n = bytes.len() / 4;
    let (wu, hu) = (w as usize, h as usize);
    let spp = secs / w as f64;
    let half = h as f32 / 2.0 - 2.0 * px;
    {
        let s = img.make_mut_slice();
        for x in 0..wu {
            let t = start + x as f64 * spp;
            if t < 0.0 {
                continue;
            }
            let b0 = (t * BINS_PER_SEC) as usize;
            if b0 >= n {
                break;
            }
            let b1 = (((t + spp) * BINS_PER_SEC) as usize).max(b0 + 1).min(n);
            let v = bands(bytes, b0, b1)[0] as f32 / 255.0 * half;
            let mid = h as f32 / 2.0;
            for y in ((mid - v).max(0.0) as usize)..((mid + v) as usize).min(hu) {
                s[y * wu + x].a = 230;
            }
        }
        if let Some(g) = grid.filter(|g| g.bpm > 0.0) {
            let bar = 240.0 / g.bpm;
            let ls = lines.make_mut_slice();
            let mut k = ((start - g.offset) / bar).ceil() as i64;
            let lw = px.round().max(1.0) as usize;
            loop {
                let x = ((g.offset + k as f64 * bar - start) / spp).round();
                if x >= w as f64 {
                    break;
                }
                if x >= 0.0 {
                    for dx in 0..lw {
                        let xx = x as usize + dx;
                        if xx < wu {
                            for y in 0..hu {
                                ls[y * wu + xx].a = 255;
                            }
                        }
                    }
                }
                k += 1;
            }
        }
    }
    (Image::from_rgba8(img), Image::from_rgba8(lines))
}

/// One pixel per chunk: which parts of the track are separated.
pub fn chunk_map(map: &str) -> Image {
    let w = map.len().max(1) as u32;
    let mut img = mask(w, 1);
    for (p, c) in img.make_mut_slice().iter_mut().zip(map.bytes()) {
        if c == b'1' {
            p.a = 255;
        }
    }
    Image::from_rgba8(img)
}

/// Peaks (0..255 each) as a centred waveform mask.
pub fn peaks(p: &[u8], w: u32, h: u32) -> Image {
    let mut img = mask(w, h);
    if p.is_empty() {
        return Image::from_rgba8(img);
    }
    let (wu, hu) = (w as usize, h as usize);
    let s = img.make_mut_slice();
    for x in 0..wu {
        let k = (x * p.len() / wu).min(p.len() - 1);
        let hh = (p[k] as f32 / 255.0 * h as f32 * 0.92).max(1.0);
        let y0 = ((h as f32 - hh) / 2.0) as usize;
        for y in y0..((h as f32 + hh) / 2.0) as usize {
            if y < hu {
                s[y * wu + x].a = 255;
            }
        }
    }
    Image::from_rgba8(img)
}
