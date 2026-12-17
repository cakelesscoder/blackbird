//! "Check tempos by ear" (ported from components/TempoCheck.tsx): a clip of a song whose tempo
//! could be read more than one way plays on a loop with a click at the tempo you pick; you
//! choose the one that matches the beat. Answers become the song's BPM and are kept for tuning
//! the detector.
//!
//! The clip plays on its own small output stream (cpal), only while the dialog is open.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};

use blackbird_core::commands as cmd;
use blackbird_core::player::{Song, TempoCheckSong};

use crate::ctx::Ctx;
use crate::{AppWindow, Dj, TempoOpt};

const CLIP_SECS: f64 = 20.0;

#[derive(Clone)]
struct Clip {
    start: f64,
    rate: u32,
    // Interleaved stereo.
    samples: Arc<Vec<f32>>,
    peaks: Vec<u8>,
}

impl Clip {
    fn secs(&self) -> f64 {
        self.samples.len() as f64 / 2.0 / self.rate as f64
    }
}

/// What the audio callback reads.
#[derive(Default)]
struct Play {
    clip: Option<Clip>,
    // Position in clip frames.
    pos: f64,
    // Click times within the clip (seconds), sorted.
    clicks: Vec<f64>,
    // Seconds since the last click started (None: silent).
    click_age: Option<f64>,
}

struct State {
    ui: slint::Weak<AppWindow>,
    ctx: Arc<Ctx>,
    songs: Vec<TempoCheckSong>,
    idx: usize,
    answered: usize,
    clips: HashMap<String, Clip>,
    pick: f64,
    taps: Vec<Instant>,
    play: Arc<Mutex<Play>>,
    stream: Option<cpal::Stream>,
    timer: Timer,
    gen: u64,
}

thread_local! {
    static ST: RefCell<Option<Rc<RefCell<State>>>> = const { RefCell::new(None) };
}

fn state() -> Option<Rc<RefCell<State>>> {
    ST.with(|s| s.borrow().clone())
}

pub fn install(ui: &AppWindow, ctx: &Arc<Ctx>) {
    let st = Rc::new(RefCell::new(State {
        ui: ui.as_weak(),
        ctx: ctx.clone(),
        songs: Vec::new(),
        idx: 0,
        answered: 0,
        clips: HashMap::new(),
        pick: 0.0,
        taps: Vec::new(),
        play: Arc::new(Mutex::new(Play::default())),
        stream: None,
        timer: Timer::default(),
        gen: 0,
    }));
    ST.with(|s| *s.borrow_mut() = Some(st));
    let g = ui.global::<Dj>();
    g.on_tc_start(|| open(None));
    g.on_tc_preview(preview);
    g.on_tc_tap(tap);
    g.on_tc_answer(|b| answer(if b > 0.0 { Some(b as f64) } else { None }));
    g.on_tc_use_taps(|| {
        if let Some(b) = tapped_bpm() {
            answer(Some((b * 10.0).round() / 10.0));
        }
    });
    g.on_tc_skip(|| next(false));
    g.on_tc_close(close);
}

fn with_ui(f: impl FnOnce(&Dj)) {
    if let Some(st) = state() {
        if let Some(ui) = st.borrow().ui.upgrade() {
            f(&ui.global::<Dj>());
        }
    }
}

/// Open the dialog: these songs, or (None) the whole library.
pub fn open(from: Option<Vec<Song>>) {
    let Some(st) = state() else { return };
    let ctx = st.borrow().ctx.clone();
    {
        let mut s = st.borrow_mut();
        s.songs.clear();
        s.idx = 0;
        s.answered = 0;
        s.gen += 1;
    }
    with_ui(|g| {
        g.set_tc_open(true);
        g.set_tc_done(false);
        g.set_tc_title(SharedString::new());
        g.set_tc_status("Finding songs whose tempo could be read more than one way…".into());
    });
    let for_list = from.is_some();
    let core = ctx.core.clone();
    let gen = st.borrow().gen;
    blackbird_core::host::async_runtime::spawn(async move {
        let r = cmd::tempo_check_songs(&core, 40, from).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(st) = state() else { return };
            if st.borrow().gen != gen {
                return;
            }
            match r {
                Ok(l) if !l.is_empty() => {
                    st.borrow_mut().songs = l;
                    with_ui(|g| g.set_tc_status(SharedString::new()));
                    show(&st);
                }
                Ok(_) => with_ui(|g| {
                    g.set_tc_status(
                        if for_list {
                            "Nothing to check here: none of these songs has a tempo that could be read more than one way (or they're not analysed yet, or you've rated them)."
                        } else {
                            "No songs to check: none of your analysed songs sit in the range where the tempo is ambiguous, or you've rated them all."
                        }
                        .into(),
                    )
                }),
                Err(e) => with_ui(|g| g.set_tc_status(e.into())),
            }
        });
    });
}

fn candidates(bpm: f64) -> Vec<(f64, &'static str)> {
    [(bpm / 2.0, "half"), (bpm * 2.0 / 3.0, "×⅔"), (bpm, "Blackbird's reading"), (bpm * 1.5, "×1½"), (bpm * 2.0, "double")].into_iter().filter(|c| c.0 >= 60.0 && c.0 <= 200.0).collect()
}

/// Show the current song (fetching its clip, and the next one's).
fn show(st: &Rc<RefCell<State>>) {
    let (cur, next, ctx, n, idx) = {
        let s = st.borrow();
        (s.songs.get(s.idx).cloned(), s.songs.get(s.idx + 1).cloned(), s.ctx.clone(), s.songs.len(), s.idx)
    };
    {
        let mut s = st.borrow_mut();
        s.pick = 0.0;
        s.taps.clear();
        let mut p = s.play.lock();
        p.clip = None;
        p.clicks.clear();
    }
    let Some(cur) = cur else {
        let answered = st.borrow().answered;
        stop_audio(st);
        with_ui(|g| {
            g.set_tc_done(true);
            g.set_tc_done_text(
                if answered > 0 { format!("Thanks: {answered} answer{} saved and applied to those songs.", if answered == 1 { "" } else { "s" }) } else { "That's all of them.".into() }.into(),
            );
        });
        return;
    };
    let opts: Vec<TempoOpt> = candidates(cur.bpm).into_iter().map(|(b, l)| TempoOpt { bpm: b as f32, label: l.into() }).collect();
    let album = [cur.song.album.clone().unwrap_or_default(), cur.song.extra.get("genre").and_then(|g| g.as_str()).unwrap_or("").to_string()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    with_ui(|g| {
        g.set_tc_title(cur.song.title.clone().into());
        g.set_tc_artist(cur.song.artist.clone().unwrap_or_default().into());
        g.set_tc_album(album.into());
        g.set_tc_count(format!("Song {} of {n}", idx + 1).into());
        g.set_tc_options(ModelRc::from(Rc::new(VecModel::from(opts))));
        g.set_tc_pick(0.0);
        g.set_tc_ready(false);
        g.set_tc_wave(Image::default());
        g.set_tc_clicks(ModelRc::default());
        g.set_tc_cover(Image::default());
        g.set_tc_tap_bpm("– BPM".into());
        g.set_tc_tap_note("Tap along with the beat you feel (click TAP or press Space) to see its tempo".into());
        g.set_tc_tap_use(false);
    });
    if let Some(c) = cur.song.extra.get("coverArt").and_then(|c| c.as_str()) {
        let want = cur.song.id.clone();
        let st2 = st.clone();
        ctx.covers.load(c, 128, move |img| {
            let s = st2.borrow();
            if s.songs.get(s.idx).is_some_and(|x| x.song.id == want) {
                drop(s);
                with_ui(|g| g.set_tc_cover(img));
            }
        });
    }
    fetch(st, &cur, true);
    if let Some(n) = next {
        fetch(st, &n, false);
    }
}

fn fetch(st: &Rc<RefCell<State>>, s: &TempoCheckSong, show_it: bool) {
    let id = s.song.id.clone();
    if let Some(c) = st.borrow().clips.get(&id).cloned() {
        if show_it {
            start_clip(st, c);
        }
        return;
    }
    let core = st.borrow().ctx.core.clone();
    let song = s.song.clone();
    let at = (song.duration.unwrap_or(120.0) * 0.35).max(0.0);
    blackbird_core::host::async_runtime::spawn(async move {
        let r = cmd::tempo_clip(&core, song, at, CLIP_SECS).await.and_then(|b| decode(&b).ok_or_else(|| "couldn't read the clip".to_string()));
        let _ = slint::invoke_from_event_loop(move || {
            let Some(st) = state() else { return };
            match r {
                Ok(c) => {
                    st.borrow_mut().clips.insert(id.clone(), c.clone());
                    let cur = st.borrow().songs.get(st.borrow().idx).map(|x| x.song.id.clone());
                    if cur.as_deref() == Some(id.as_str()) {
                        start_clip(&st, c);
                    }
                }
                Err(e) => {
                    let cur = st.borrow().songs.get(st.borrow().idx).map(|x| x.song.id.clone());
                    if cur.as_deref() == Some(id.as_str()) {
                        with_ui(|g| g.set_tc_status(format!("Couldn't play this song: {e}").into()));
                    }
                }
            }
        });
    });
}

/// [start secs as f64 LE][WAV, 16-bit stereo]
fn decode(b: &[u8]) -> Option<Clip> {
    let start = f64::from_le_bytes(b.get(..8)?.try_into().ok()?);
    let wav = &b[8..];
    let rate = u32::from_le_bytes(wav.get(24..28)?.try_into().ok()?);
    let data = wav.get(44..)?;
    let samples: Vec<f32> = data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect();
    let frames = samples.len() / 2;
    let cols = 600;
    let mut peaks = vec![0f32; cols];
    for (i, p) in peaks.iter_mut().enumerate() {
        let (a, z) = (i * frames / cols, ((i + 1) * frames / cols).min(frames));
        let mut m = 0f32;
        let mut j = a;
        while j < z {
            m = m.max(samples[j * 2].abs()).max(samples[j * 2 + 1].abs());
            j += 4;
        }
        *p = m;
    }
    let top = peaks.iter().cloned().fold(1e-6, f32::max);
    Some(Clip { start, rate, samples: Arc::new(samples), peaks: peaks.iter().map(|p| (p / top * 255.0) as u8).collect() })
}

fn start_clip(st: &Rc<RefCell<State>>, c: Clip) {
    let scale = st.borrow().ui.upgrade().map(|u| u.window().scale_factor()).unwrap_or(1.0);
    with_ui(|g| {
        g.set_tc_wave(super::wave::peaks(&c.peaks, (516.0 * scale) as u32, (64.0 * scale) as u32));
        g.set_tc_ready(true);
        g.set_tc_status(SharedString::new());
    });
    {
        let s = st.borrow();
        let mut p = s.play.lock();
        p.clip = Some(c);
        p.pos = 0.0;
        p.click_age = None;
    }
    ensure_audio(st);
    set_clicks(st);
    let st2 = st.clone();
    st.borrow().timer.start(TimerMode::Repeated, Duration::from_millis(33), move || {
        let s = st2.borrow();
        let p = s.play.lock();
        if let Some(c) = &p.clip {
            let f = (p.pos / c.rate as f64 / c.secs()) as f32;
            drop(p);
            with_ui(|g| g.set_tc_play(f));
        }
    });
}

fn ensure_audio(st: &Rc<RefCell<State>>) {
    if st.borrow().stream.is_some() || std::env::var_os("BLACKBIRD_SILENT").is_some() {
        return;
    }
    let play = st.borrow().play.clone();
    let Some(dev) = cpal::default_host().default_output_device() else { return };
    let Ok(cfg) = dev.default_output_config() else { return };
    let out_rate = cfg.sample_rate().0 as f64;
    let ch = cfg.channels() as usize;
    let config: cpal::StreamConfig = cfg.into();
    let stream = dev.build_output_stream(
        &config,
        move |out: &mut [f32], _| {
            let mut p = play.lock();
            let Some(c) = p.clip.clone() else {
                out.fill(0.0);
                return;
            };
            let frames = c.samples.len() / 2;
            if frames == 0 {
                out.fill(0.0);
                return;
            }
            let step = c.rate as f64 / out_rate;
            let len = c.secs();
            for f in out.chunks_mut(ch) {
                let i = (p.pos as usize).min(frames - 1);
                let (mut l, mut r) = (c.samples[i * 2] * 0.8, c.samples[i * 2 + 1] * 0.8);
                let t0 = p.pos / c.rate as f64;
                p.pos += step;
                if p.pos >= frames as f64 {
                    p.pos -= frames as f64;
                }
                let t1 = p.pos / c.rate as f64;
                // A click starting in this frame?
                let crossed = if t1 >= t0 { p.clicks.iter().any(|&t| t > t0 && t <= t1) } else { p.clicks.iter().any(|&t| t > t0 || t <= t1) };
                if crossed {
                    p.click_age = Some(0.0);
                }
                if let Some(a) = p.click_age {
                    let env = if a < 0.002 { a / 0.002 } else { (-(a - 0.002) / 0.008).exp() };
                    let s = (a * 1800.0 * std::f64::consts::TAU).sin() * env * 0.6;
                    l += s as f32;
                    r += s as f32;
                    let a = a + 1.0 / out_rate;
                    p.click_age = if a > 0.05 { None } else { Some(a) };
                }
                let _ = len;
                f[0] = l;
                if ch > 1 {
                    f[1] = r;
                    for x in f.iter_mut().skip(2) {
                        *x = 0.0;
                    }
                }
            }
        },
        |e| eprintln!("tempo check audio: {e}"),
        None,
    );
    if let Ok(s) = stream {
        let _ = s.play();
        st.borrow_mut().stream = Some(s);
    }
}

fn stop_audio(st: &Rc<RefCell<State>>) {
    let mut s = st.borrow_mut();
    s.stream = None;
    s.timer.stop();
    s.play.lock().clip = None;
}

fn click_times(c: &Clip, s: &TempoCheckSong, bpm: f64) -> Vec<f64> {
    let period = 60.0 / bpm;
    let len = c.secs();
    let mut out = Vec::new();
    let mut k = ((c.start - s.offset) / period - 1e-6).ceil() as i64;
    loop {
        let t = s.offset + k as f64 * period - c.start;
        if t >= len {
            break;
        }
        if t >= 0.0 {
            out.push(t);
        }
        k += 1;
    }
    out
}

fn set_clicks(st: &Rc<RefCell<State>>) {
    let s = st.borrow();
    let Some(cur) = s.songs.get(s.idx) else { return };
    let mut p = s.play.lock();
    let Some(c) = p.clip.clone() else { return };
    p.clicks = if s.pick > 0.0 { click_times(&c, cur, s.pick) } else { Vec::new() };
    let len = c.secs();
    let marks: Vec<f32> = p.clicks.iter().map(|t| (t / len) as f32).collect();
    drop(p);
    let pick = s.pick;
    drop(s);
    with_ui(|g| {
        g.set_tc_pick(pick as f32);
        g.set_tc_clicks(ModelRc::from(Rc::new(VecModel::from(marks))));
    });
}

fn preview(bpm: f32) {
    let Some(st) = state() else { return };
    let cur = st.borrow().pick;
    st.borrow_mut().pick = if bpm <= 0.0 || (cur - bpm as f64).abs() < 0.01 { 0.0 } else { bpm as f64 };
    set_clicks(&st);
}

fn tapped_bpm() -> Option<f64> {
    let st = state()?;
    let s = st.borrow();
    if s.taps.len() < 3 {
        return None;
    }
    let mut gaps: Vec<f64> = s.taps.windows(2).map(|w| w[1].duration_since(w[0]).as_secs_f64()).collect();
    gaps.sort_by(|a, b| a.total_cmp(b));
    Some(60.0 / gaps[gaps.len() / 2])
}

fn tap() {
    let Some(st) = state() else { return };
    {
        let mut s = st.borrow_mut();
        let now = Instant::now();
        if s.taps.last().is_some_and(|t| now.duration_since(*t) > Duration::from_secs(2)) {
            s.taps.clear();
        }
        s.taps.push(now);
        if s.taps.len() > 9 {
            s.taps.remove(0);
        }
    }
    with_ui(|g| g.set_tc_flash(g.get_tc_flash() + 1));
    let n = st.borrow().taps.len();
    let Some(bpm) = tapped_bpm() else {
        with_ui(|g| {
            g.set_tc_tap_bpm("– BPM".into());
            g.set_tc_tap_note("Keep tapping…".into());
        });
        return;
    };
    let cur = st.borrow().songs.get(st.borrow().idx).map(|x| x.bpm).unwrap_or(0.0);
    let opts = candidates(cur);
    let near = opts.iter().min_by(|a, b| (a.0 / bpm).ln().abs().total_cmp(&(b.0 / bpm).ln().abs())).copied();
    let close = near.filter(|n| (n.0 / bpm).ln().abs() < 0.08);
    with_ui(|g| {
        g.set_tc_tap_bpm(format!("{:.1} BPM", bpm).into());
        g.set_tc_tap_note(
            if n < 4 {
                "Keep tapping…"
            } else if close.is_some() {
                "From your taps: the nearest tempo is picked for you"
            } else {
                "None of the tempos below is close: keep tapping, or use your tapped tempo"
            }
            .into(),
        );
        g.set_tc_tap_use(n >= 4 && close.is_none());
    });
    if n >= 4 {
        if let Some(c) = close {
            if (st.borrow().pick - c.0).abs() > 0.01 {
                st.borrow_mut().pick = c.0;
                set_clicks(&st);
            }
        }
    }
}

fn answer(chosen: Option<f64>) {
    let Some(st) = state() else { return };
    let (cur, core) = {
        let s = st.borrow();
        (s.songs.get(s.idx).cloned(), s.ctx.core.clone())
    };
    if let Some(cur) = cur {
        cmd::tempo_vote(&core, cur.song, cur.bpm, chosen);
        st.borrow_mut().answered += 1;
    }
    next(true);
}

fn next(_answered: bool) {
    let Some(st) = state() else { return };
    st.borrow_mut().idx += 1;
    show(&st);
}

fn close() {
    let Some(st) = state() else { return };
    stop_audio(&st);
    {
        let mut s = st.borrow_mut();
        s.gen += 1;
        s.clips.clear();
        s.songs.clear();
    }
    with_ui(|g| g.set_tc_open(false));
}
