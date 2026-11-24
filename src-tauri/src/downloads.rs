//! Offline downloads: original files saved under ~/Music/Deckdrome/Artist/Album/,
//! indexed by song id so playback prefers the local copy.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::config;
use crate::player::Song;
use crate::subsonic::Subsonic;

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub song: Song,
}

#[derive(Clone, Serialize)]
pub struct Progress {
    pub id: String,
    pub title: String,
    pub state: &'static str, // queued | downloading | done | error
    pub received: u64,
    pub total: u64,
    pub error: Option<String>,
}

pub struct Downloads {
    index: Mutex<HashMap<String, Entry>>,
    index_path: PathBuf,
    pub root: PathBuf,
    queue: Mutex<VecDeque<Song>>,
    active: Mutex<HashMap<String, Progress>>,
    workers: Mutex<usize>,
}

const MAX_WORKERS: usize = 3;

fn clean(s: &str) -> String {
    let s: String = s
        .chars()
        .map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() { '_' } else { c })
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "Unknown".into() } else { s.chars().take(120).collect() }
}

impl Downloads {
    pub fn new() -> Arc<Self> {
        let index_path = config::data_dir().join("downloads.json");
        let mut index: HashMap<String, Entry> = config::load(&index_path).unwrap_or_default();
        index.retain(|_, e| e.path.exists());
        Arc::new(Self {
            index: Mutex::new(index),
            index_path,
            root: config::music_dir(),
            queue: Mutex::new(VecDeque::new()),
            active: Mutex::new(HashMap::new()),
            workers: Mutex::new(0),
        })
    }

    pub fn local_path(&self, id: &str) -> Option<PathBuf> {
        self.index.lock().get(id).map(|e| e.path.clone()).filter(|p| p.exists())
    }

    pub fn list(&self) -> Vec<Entry> {
        let mut v: Vec<Entry> = self.index.lock().values().cloned().collect();
        v.sort_by(|a, b| {
            let k = |e: &Entry| (e.song.artist.clone().unwrap_or_default().to_lowercase(), e.song.album.clone().unwrap_or_default().to_lowercase(), e.song.extra.get("discNumber").and_then(|v| v.as_u64()).unwrap_or(0), e.song.extra.get("track").and_then(|v| v.as_u64()).unwrap_or(0));
            k(a).cmp(&k(b))
        });
        v
    }

    pub fn progress(&self) -> Vec<Progress> {
        self.active.lock().values().cloned().collect()
    }

    fn save_index(&self) {
        let idx = self.index.lock().clone();
        if let Err(e) = config::save(&self.index_path, &idx) {
            eprintln!("failed to save download index: {e}");
        }
    }

    pub fn delete(&self, id: &str) -> anyhow::Result<()> {
        let entry = self.index.lock().remove(id);
        if let Some(e) = entry {
            let _ = std::fs::remove_file(&e.path);
            // tidy up empty album/artist dirs
            let mut dir = e.path.parent().map(|p| p.to_path_buf());
            while let Some(d) = dir {
                if d == self.root || std::fs::remove_dir(&d).is_err() {
                    break;
                }
                dir = d.parent().map(|p| p.to_path_buf());
            }
        }
        self.save_index();
        Ok(())
    }

    fn target_path(&self, s: &Song) -> PathBuf {
        let artist = s.extra.get("albumArtist").and_then(|v| v.as_str()).map(str::to_string).or_else(|| s.artist.clone()).unwrap_or_default();
        let album = s.album.clone().unwrap_or_default();
        let track = s.extra.get("track").and_then(|v| v.as_u64());
        let disc = s.extra.get("discNumber").and_then(|v| v.as_u64()).filter(|&d| d > 1);
        let ext = s.suffix.clone().unwrap_or_else(|| "mp3".into());
        let mut name = String::new();
        if let Some(d) = disc {
            name.push_str(&format!("{d}-"));
        }
        if let Some(t) = track {
            name.push_str(&format!("{t:02} - "));
        }
        name.push_str(&clean(&s.title));
        self.root.join(clean(&artist)).join(clean(&album)).join(format!("{name}.{}", clean(&ext)))
    }

    pub fn enqueue(self: &Arc<Self>, app: AppHandle, api: Subsonic, songs: Vec<Song>) {
        {
            let idx = self.index.lock();
            let mut q = self.queue.lock();
            let mut active = self.active.lock();
            for s in songs {
                if idx.contains_key(&s.id) || active.get(&s.id).is_some_and(|p| p.state != "error") {
                    continue;
                }
                active.insert(s.id.clone(), Progress { id: s.id.clone(), title: s.title.clone(), state: "queued", received: 0, total: 0, error: None });
                q.push_back(s);
            }
        }
        let _ = app.emit("downloads", self.progress());
        let mut w = self.workers.lock();
        while *w < MAX_WORKERS && !self.queue.lock().is_empty() {
            *w += 1;
            let me = self.clone();
            let app = app.clone();
            let api = api.clone();
            tauri::async_runtime::spawn(async move { me.worker(app, api).await });
        }
    }

    async fn worker(self: Arc<Self>, app: AppHandle, api: Subsonic) {
        loop {
            let next = self.queue.lock().pop_front();
            let Some(song) = next else { break };
            let id = song.id.clone();
            let result = self.fetch(&app, &api, song).await;
            {
                let mut a = self.active.lock();
                if let Some(p) = a.get_mut(&id) {
                    match &result {
                        Ok(()) => p.state = "done",
                        Err(e) => {
                            p.state = "error";
                            p.error = Some(e.to_string());
                        }
                    }
                }
            }
            let _ = app.emit("downloads", self.progress());
            if result.is_ok() {
                let _ = app.emit("downloads-changed", ());
            }
        }
        *self.workers.lock() -= 1;
        // Clear finished entries once everything is idle.
        if *self.workers.lock() == 0 {
            self.active.lock().retain(|_, p| p.state == "error");
            let _ = app.emit("downloads", self.progress());
        }
    }

    async fn fetch(&self, app: &AppHandle, api: &Subsonic, song: Song) -> anyhow::Result<()> {
        let path = self.target_path(&song);
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        let client = reqwest::Client::new();
        let resp = client.get(api.download_url(&song.id)).send().await?.error_for_status()?;
        let ct = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        if ct.contains("json") || ct.contains("xml") {
            anyhow::bail!("server refused download (is downloading enabled for your user?)");
        }
        let total = resp.content_length().unwrap_or(0);
        let tmp = path.with_extension("part");
        let mut file = tokio::fs::File::create(&tmp).await?;
        let mut stream = resp.bytes_stream();
        let mut received = 0u64;
        let mut last_emit = std::time::Instant::now();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            file.write_all(&chunk).await?;
            received += chunk.len() as u64;
            if last_emit.elapsed().as_millis() > 250 {
                last_emit = std::time::Instant::now();
                if let Some(p) = self.active.lock().get_mut(&song.id) {
                    p.state = "downloading";
                    p.received = received;
                    p.total = total;
                }
                let _ = app.emit("downloads", self.progress());
            }
        }
        file.flush().await?;
        drop(file);
        tokio::fs::rename(&tmp, &path).await?;
        self.index.lock().insert(song.id.clone(), Entry { path, size: received, song });
        self.save_index();
        Ok(())
    }
}
