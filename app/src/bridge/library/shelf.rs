//! The album shelf at the top of Albums, drawn in 3D by `shelf3d`: record sleeves on a sweeping
//! row with real perspective, spines and a floor reflection. Slint asks for a frame from a
//! binding on the shelf's (animated) position, so frames are only made while it moves, its size
//! changes or a cover arrives; clicks are mapped back to albums through the last frame.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use super::lists::{card_at, cards_len};
use crate::bridge::shell::cover;
use crate::{Albums, AppWindow};

/// Most pixels per frame; bigger shelves are drawn smaller and stretched.
const BUDGET: f32 = 1_300_000.0;

thread_local! {
    static TEX: RefCell<HashMap<(String, i32), Rc<shelf3d::Tex>>> = RefCell::new(HashMap::new());
    /// The last frame's sleeve outlines, and the scale it was drawn at.
    static LAST: RefCell<Option<(shelf3d::Frame, f32)>> = const { RefCell::new(None) };
}

fn tex(id: &str, px: i32) -> Option<Rc<shelf3d::Tex>> {
    if id.is_empty() {
        return None;
    }
    let key = (id.to_string(), px);
    if let Some(t) = TEX.with(|t| t.borrow().get(&key).cloned()) {
        return Some(t);
    }
    // Not decoded yet: `cover` starts the load and bumps Lib.ver when it lands (a new frame).
    let img = cover(id, px)?;
    let t = Rc::new(to_tex(&img)?);
    TEX.with(|m| {
        let mut m = m.borrow_mut();
        if m.len() > 160 {
            m.clear();
        }
        m.insert(key, t.clone());
    });
    Some(t)
}

fn to_tex(img: &Image) -> Option<shelf3d::Tex> {
    if let Some(b) = img.to_rgba8() {
        return Some(shelf3d::Tex { w: b.width() as usize, h: b.height() as usize, rgba: b.as_bytes().to_vec() });
    }
    let b = img.to_rgb8()?;
    let mut rgba = Vec::with_capacity(b.as_bytes().len() / 3 * 4);
    for p in b.as_bytes().chunks_exact(3) {
        rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    Some(shelf3d::Tex { w: b.width() as usize, h: b.height() as usize, rgba })
}

fn frame(list: &str, pos: f32, w: i32, h: i32) -> Image {
    if w < 8 || h < 8 {
        return Image::default();
    }
    let k = (BUDGET / (w as f32 * h as f32)).sqrt().min(1.0);
    let (fw, fh) = (((w as f32) * k) as usize, ((h as f32) * k) as usize);
    let look = shelf3d::Look::default();
    let reach = shelf3d::reach(fw as f32, fh as f32, &look);
    let n = cards_len(list) as i32;
    let (size, _) = shelf3d::layout(fw as f32, fh as f32);
    let px = if size > 270.0 { 512 } else { 256 };
    let lo = ((pos - reach).floor() as i32).max(0);
    let hi = ((pos + reach).ceil() as i32).min(n - 1);
    let mut texs = Vec::new();
    for i in lo..=hi {
        let id = card_at(list, i as usize).map(|c| c.cover).unwrap_or_default();
        texs.push((i, tex(&id, px)));
    }
    let items: Vec<shelf3d::Item> = texs
        .iter()
        .map(|(i, t)| shelf3d::Item { idx: *i, d: *i as f32 - pos, tex: t.as_deref(), blank: [0.2, 0.2, 0.22] })
        .collect();
    let f = shelf3d::render(fw, fh, &items, &look);
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&f.px, fw as u32, fh as u32);
    LAST.with(|l| *l.borrow_mut() = Some((f, k)));
    Image::from_rgba8_premultiplied(buf)
}

/// The album under (x, y) in physical pixels of the shelf, or -1.
fn hit(x: f32, y: f32) -> i32 {
    LAST.with(|l| l.borrow().as_ref().and_then(|(f, k)| f.hit(x * k, y * k))).unwrap_or(-1)
}

pub fn install(ui: &AppWindow) {
    let al = ui.global::<Albums>();
    al.on_cf_frame(|pos, w, h, _ver| frame("albums", pos, w, h));
    al.on_cf_hit(|x, y| hit(x, y));
}
