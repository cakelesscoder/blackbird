//! Cover art, decoded at the size it's shown (never full size), kept in a small memory cache
//! and a disk cache of thumbnails. Callbacks run on the UI thread.
//!
//! Sizes are rounded up to a few steps (64, 128, 256, 512, 1024 px) so a cover shown at
//! slightly different sizes is decoded once.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use parking_lot::{Condvar, Mutex};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use blackbird_core::player::Core;

/// Memory cache budget for decoded covers.
const CACHE_BYTES: usize = 40 << 20;

type Key = (String, u32);
type Callback = Box<dyn FnOnce(Image)>;

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

#[derive(Default)]
struct Cache {
    images: HashMap<Key, (Image, usize, u64)>,
    bytes: usize,
    tick: u64,
    waiting: HashMap<Key, Vec<Callback>>,
}

impl Cache {
    fn get(&mut self, k: &Key) -> Option<Image> {
        self.tick += 1;
        let t = self.tick;
        self.images.get_mut(k).map(|e| {
            e.2 = t;
            e.0.clone()
        })
    }

    fn put(&mut self, k: Key, img: Image, bytes: usize) {
        self.tick += 1;
        self.bytes += bytes;
        if let Some(old) = self.images.insert(k, (img, bytes, self.tick)) {
            self.bytes -= old.1;
        }
        while self.bytes > CACHE_BYTES && self.images.len() > 1 {
            let oldest = self.images.iter().min_by_key(|(_, e)| e.2).map(|(k, _)| k.clone()).unwrap();
            let e = self.images.remove(&oldest).unwrap();
            self.bytes -= e.1;
        }
    }
}

pub struct Covers {
    core: Arc<Core>,
    jobs: Arc<(Mutex<VecDeque<Key>>, Condvar)>,
}

pub fn bucket(px: u32) -> u32 {
    [64, 128, 256, 512, 1024].into_iter().find(|&b| b >= px).unwrap_or(1024)
}

impl Covers {
    pub fn new(core: Arc<Core>) -> Self {
        let me = Self { core, jobs: Arc::new((Mutex::new(VecDeque::new()), Condvar::new())) };
        for i in 0..3 {
            let core = me.core.clone();
            let jobs = me.jobs.clone();
            let _ = std::thread::Builder::new().name(format!("covers-{i}")).spawn(move || worker(core, jobs));
        }
        me
    }

    /// The cover `id` (a Subsonic cover id, `la-…` for local albums) at `px` physical pixels.
    /// Calls `done` on the UI thread: at once if it's cached, else when it's loaded (never if
    /// there's no cover). Call on the UI thread.
    pub fn load(&self, id: &str, px: u32, done: impl FnOnce(Image) + 'static) {
        if id.is_empty() {
            return;
        }
        let k = (id.to_string(), bucket(px));
        let hit = CACHE.with(|c| c.borrow_mut().get(&k));
        if let Some(img) = hit {
            done(img);
            return;
        }
        let first = CACHE.with(|c| {
            let mut c = c.borrow_mut();
            let w = c.waiting.entry(k.clone()).or_default();
            w.push(Box::new(done));
            w.len() == 1
        });
        if first {
            let (q, cv) = &*self.jobs;
            // Newest first: what's on screen now matters more than what scrolled past.
            q.lock().push_front(k);
            cv.notify_one();
        }
    }

    /// Already decoded at this size? (No loading.)
    pub fn cached(&self, id: &str, px: u32) -> Option<Image> {
        CACHE.with(|c| c.borrow_mut().get(&(id.to_string(), bucket(px))))
    }
}

fn worker(core: Arc<Core>, jobs: Arc<(Mutex<VecDeque<Key>>, Condvar)>) {
    let client = reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(20)).build().unwrap();
    loop {
        let k = {
            let (q, cv) = &*jobs;
            let mut q = q.lock();
            while q.is_empty() {
                cv.wait(&mut q);
            }
            q.pop_front().unwrap()
        };
        let px = fetch(&core, &client, &k.0, k.1);
        let key = k.clone();
        let _ = slint::invoke_from_event_loop(move || {
            let (cbs, img) = CACHE.with(|c| {
                let mut c = c.borrow_mut();
                let cbs = c.waiting.remove(&key).unwrap_or_default();
                let img = px.map(|(buf, bytes)| {
                    let img = Image::from_rgba8(buf);
                    c.put(key.clone(), img.clone(), bytes);
                    img
                });
                (cbs, img)
            });
            if let Some(img) = img {
                for cb in cbs {
                    cb(img.clone());
                }
            }
        });
    }
}

fn disk_path(id: &str, size: u32) -> PathBuf {
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    blackbird_core::config::cache_dir().join("thumbs").join(format!("{safe}_{size}.jpg"))
}

fn fetch(core: &Core, client: &reqwest::blocking::Client, id: &str, size: u32) -> Option<(SharedPixelBuffer<Rgba8Pixel>, usize)> {
    let disk = disk_path(id, size);
    let decoded = if let Ok(bytes) = std::fs::read(&disk) {
        image::load_from_memory(&bytes).ok()?
    } else {
        let raw = if id.starts_with("la-") {
            blackbird_core::cover_bytes(core, id).map(|(b, _)| b)
        } else {
            blackbird_core::cover_bytes(core, &format!("dl/{id}")).or_else(|| -> Option<(Vec<u8>, String)> {
                if blackbird_core::netstate::is_offline() {
                    return None;
                }
                let url = core.api.read().as_ref()?.cover_url(id, size);
                let r = client.get(url).send().ok()?;
                let json = r.headers().get(reqwest::header::CONTENT_TYPE).is_some_and(|v| v.to_str().unwrap_or("").contains("json"));
                if !r.status().is_success() || json {
                    return None;
                }
                r.bytes().ok().map(|b| (b.to_vec(), String::new()))
            }).map(|(b, _)| b)
        }?;
        let img = image::load_from_memory(&raw).ok()?;
        let img = if img.width() > size || img.height() > size { img.resize_to_fill(size, size, image::imageops::FilterType::Triangle) } else { img };
        if let Some(dir) = disk.parent() {
            let _ = std::fs::create_dir_all(dir);
            let _ = img.to_rgb8().save_with_format(&disk, image::ImageFormat::Jpeg);
        }
        img
    };
    let rgba = decoded.to_rgba8();
    let (w, h) = rgba.dimensions();
    let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), w, h);
    Some((buf, (w * h * 4) as usize))
}
