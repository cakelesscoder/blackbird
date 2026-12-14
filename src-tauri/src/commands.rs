use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::audio::analysis::WAVE_BINS_PER_SEC;
use crate::audio::engine::EngineSnapshot;
use crate::config;
use crate::downloads::{CollectionView, Entry, Status as DlStatus, Storage, Target};
use crate::player::{Core, PlayerView, Song};
use crate::subsonic::{Session, Subsonic};

type S<'a> = State<'a, Arc<Core>>;
type R<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

#[derive(Serialize)]
pub struct SessionInfo {
    url: String,
    user: String,
    name: Option<String>,
    /// Query string with auth params, for building cover-art URLs in the UI.
    auth: String,
}

fn info(api: &Subsonic) -> SessionInfo {
    let full = api.url("x", &[]);
    let auth = full.split_once('?').map(|(_, q)| q.to_string()).unwrap_or_default();
    SessionInfo { url: api.session.url.clone(), user: api.session.user.clone(), name: api.session.name.clone(), auth }
}

async fn activate(core: &Arc<Core>, session: Session) -> R<SessionInfo> {
    let api = Subsonic::new(session.clone());
    api.ping().await.map_err(|e| format!("{e:#}"))?;
    config::save(&config::session_path(), &session).map_err(err)?;
    let i = info(&api);
    *core.api.write() = Some(api);
    core.sync_track_info();
    Ok(i)
}

#[tauri::command]
pub fn get_session(core: S<'_>) -> Option<SessionInfo> {
    core.api.read().as_ref().map(info)
}

#[tauri::command]
pub async fn login(core: S<'_>, url: String, user: String, password: String) -> R<SessionInfo> {
    let api = Subsonic::from_password(&url, &user, &password);
    activate(&core, api.session).await
}

#[tauri::command]
pub fn logout(core: S<'_>) {
    *core.api.write() = None;
    let _ = std::fs::remove_file(config::session_path());
}

/// Generic Subsonic GET proxy; the UI owns the endpoint-specific logic.
#[tauri::command]
pub async fn api(core: S<'_>, endpoint: String, params: Option<HashMap<String, Value>>) -> R<Value> {
    let api = core.api.read().clone().ok_or("not connected")?;
    let mut list: Vec<(String, String)> = Vec::new();
    for (k, v) in params.unwrap_or_default() {
        match v {
            Value::Array(items) => {
                for it in items {
                    list.push((k.clone(), value_str(&it)));
                }
            }
            Value::Null => {}
            other => list.push((k, value_str(&other))),
        }
    }
    api.get(&endpoint, &list).await.map_err(|e| format!("{e:#}"))
}

fn value_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------- player ----------

#[tauri::command]
pub fn player_state(core: S<'_>) -> PlayerView {
    core.player_view()
}

#[tauri::command]
pub fn engine_state(core: S<'_>) -> EngineSnapshot {
    core.snapshot()
}

#[tauri::command]
pub fn play_queue(core: S<'_>, songs: Vec<Song>, index: usize, ordered: Option<bool>) {
    core.play_queue(songs, index, ordered.unwrap_or(true))
}

#[tauri::command]
pub fn play_index(core: S<'_>, index: usize) {
    core.play_index(index)
}

#[tauri::command]
pub fn queue_add(core: S<'_>, songs: Vec<Song>, next: bool) {
    core.queue_add(songs, next)
}

#[tauri::command]
pub fn queue_remove(core: S<'_>, index: usize) {
    core.queue_remove(index)
}

#[tauri::command]
pub fn queue_move(core: S<'_>, from: usize, to: usize) {
    core.queue_move(from, to)
}

#[tauri::command]
pub fn queue_insert(core: S<'_>, songs: Vec<Song>, at: usize) {
    core.queue_insert(songs, at)
}

#[tauri::command]
pub fn queue_remove_many(core: S<'_>, indices: Vec<usize>) {
    core.queue_remove_many(indices)
}

#[tauri::command]
pub fn queue_remove_artist(core: S<'_>, id: Option<String>, name: Option<String>) -> usize {
    core.queue_remove_artist(id, name)
}

#[tauri::command]
pub fn queue_move_many(core: S<'_>, indices: Vec<usize>, to: Option<usize>) {
    core.queue_move_many(indices, to)
}

#[tauri::command]
pub fn queue_clear_played(core: S<'_>) {
    core.queue_clear_played()
}

#[tauri::command]
pub fn queue_shuffle_upcoming(core: S<'_>) {
    core.queue_shuffle_upcoming()
}

/// Re-plan the upcoming queue for smooth mixing, or analyse the new songs first and plan after.
#[tauri::command]
pub fn queue_replan(core: S<'_>) -> crate::player::Replan {
    core.queue_replan()
}

#[tauri::command]
pub fn queue_clear(core: S<'_>) {
    core.queue_clear()
}

/// Test runs: parts of the interface to hide (SKYLARK_DEBUG_FLAGS=nojog,nowave…), for measuring what costs what.
#[tauri::command]
pub fn debug_flags() -> Vec<String> {
    std::env::var("SKYLARK_DEBUG_FLAGS").map(|v| v.split(',').filter(|s| !s.is_empty()).map(str::to_string).collect()).unwrap_or_default()
}

/// Mix songs into the rest of the queue, spread through it. Returns how many were added.
#[tauri::command]
pub fn queue_scatter(core: S<'_>, songs: Vec<Song>) -> usize {
    core.queue_scatter(songs)
}

/// Order songs so each transition mixes smoothly (tempo, key, artist variety).
#[tauri::command]
pub fn flow_order(core: S<'_>, songs: Vec<Song>) -> Vec<Song> {
    core.flow_order(songs)
}

#[tauri::command]
pub fn skip_deck(core: S<'_>, deck: usize) {
    core.skip_deck(deck)
}

#[tauri::command]
pub fn next(core: S<'_>) {
    core.next()
}

#[tauri::command]
pub fn prev(core: S<'_>) {
    core.prev()
}

#[tauri::command]
pub fn toggle_play(core: S<'_>) {
    core.toggle_play()
}

#[tauri::command]
pub fn seek(core: S<'_>, secs: f64) {
    core.seek(secs)
}

#[tauri::command]
pub fn set_shuffle(core: S<'_>, on: bool) {
    core.set_shuffle(on)
}

#[tauri::command]
pub fn set_repeat(core: S<'_>, mode: String) {
    core.set_repeat(&mode)
}

#[tauri::command]
pub fn set_crossfade(core: S<'_>, secs: f32, sync: bool) {
    core.set_crossfade(secs, sync)
}

#[tauri::command]
pub fn set_volume(core: S<'_>, volume: f32) {
    core.set_volume(volume)
}

#[tauri::command]
pub fn set_eq(core: S<'_>, eq: crate::config::EqSettings) {
    core.set_eq(eq)
}

#[tauri::command]
pub fn set_dj_mode(core: S<'_>, on: bool) {
    core.set_dj_mode(on)
}

#[tauri::command]
pub fn set_media_behaviour(core: S<'_>, other_media: String, pause_others: bool, inhibit_idle: bool) {
    core.set_media_behaviour(other_media, pause_others, inhibit_idle)
}

/// How much of each track Auto DJ plays: "full" | "medium" | "short".
#[tauri::command]
pub fn set_mix_play(core: S<'_>, play: String) {
    core.set_mix_play(&play)
}

/// Auto DJ plays live recordings, or skips them.
#[tauri::command]
pub fn set_mix_live(core: S<'_>, on: bool) {
    core.set_mix_live(on)
}

/// Auto DJ blends on separated stems when both tracks have them.
#[tauri::command]
pub fn set_mix_cue(core: S<'_>, n: u8) {
    core.set_mix_cue(n)
}

#[tauri::command]
pub fn set_mix_stems(core: S<'_>, on: bool) {
    core.set_mix_stems(on)
}

#[tauri::command]
pub fn set_restore_tempo(core: S<'_>, on: bool) {
    core.set_restore_tempo(on)
}

#[tauri::command]
pub fn set_normalize(core: S<'_>, mode: String) {
    core.set_normalize(&mode)
}

#[tauri::command]
pub fn set_auto(core: S<'_>, on: bool) {
    core.set_auto(on)
}

// ---------- DJ ----------

fn check_deck(deck: usize) -> R<usize> {
    if deck < 2 { Ok(deck) } else { Err("bad deck".into()) }
}

#[tauri::command]
pub fn deck_load(core: S<'_>, deck: usize, song: Song) -> R<()> {
    core.deck_load(check_deck(deck)?, song);
    Ok(())
}

#[tauri::command]
pub fn deck_toggle(core: S<'_>, deck: usize) -> R<()> {
    core.engine.lock().toggle(check_deck(deck)?);
    Ok(())
}

#[tauri::command]
pub fn deck_cue(core: S<'_>, deck: usize) -> R<()> {
    core.engine.lock().cue(check_deck(deck)?);
    Ok(())
}

#[tauri::command]
pub fn deck_seek(core: S<'_>, deck: usize, secs: f64, quantize: Option<bool>) -> R<()> {
    let deck = check_deck(deck)?;
    let mut e = core.engine.lock();
    if quantize == Some(true) {
        // Waits for the end of the bar, then carries on from the bar nearest `secs`.
        e.seek_on_bar(deck, secs, false);
    } else {
        e.seek(deck, secs);
    }
    Ok(())
}

#[tauri::command]
pub fn deck_set(core: S<'_>, deck: usize, param: String, value: f64) -> R<()> {
    core.engine.lock().set_param(check_deck(deck)?, &param, value);
    Ok(())
}

#[tauri::command]
pub fn deck_sync(core: S<'_>, deck: usize) -> R<bool> {
    Ok(core.engine.lock().sync(check_deck(deck)?))
}

#[tauri::command]
pub fn deck_loop(core: S<'_>, deck: usize, action: String, beats: Option<f64>) -> R<()> {
    let deck = check_deck(deck)?;
    let mut e = core.engine.lock();
    match action.as_str() {
        "beats" => e.loop_beats(deck, beats.unwrap_or(4.0)),
        "halve" => e.loop_scale(deck, 0.5),
        "double" => e.loop_scale(deck, 2.0),
        "mark" => e.loop_mark(deck),
        _ => e.loop_exit(deck),
    }
    Ok(())
}

/// Vinyl-style scratching: action = "start" | "move" | "end".
#[tauri::command]
pub fn deck_scratch(core: S<'_>, deck: usize, action: String, delta: Option<f64>, both: Option<bool>) -> R<()> {
    let deck = check_deck(deck)?;
    let mut e = core.engine.lock();
    match action.as_str() {
        // `both`: a hand on both records, the other deck moving in step with this one.
        "start" if both == Some(true) => e.scratch_start_pair(deck),
        "start" => e.scratch_start(deck),
        "move" => e.scratch_move(deck, delta.unwrap_or(0.0)),
        // On release, `delta` is how fast the hand was moving the record (1 = normal play): a throw.
        _ => e.scratch_end(deck, delta.unwrap_or(0.0)),
    }
    Ok(())
}

/// One-button DJ transition into `to` over `bars` bars.
#[tauri::command]
pub fn mix_to(core: S<'_>, to: usize, bars: f64, style: String) -> R<f64> {
    let to = check_deck(to)?;
    let bars = bars.clamp(0.5, 64.0);
    let style = mix_style(&core, to, bars, &style);
    core.mix_to(to, bars, style).map_err(|e| e.to_string())
}

/// A mix style by name. "auto" picks as Auto DJ does: a stem blend when both tracks have
/// stems (the engine falls back to a bass swap if they aren't separated over the whole mix),
/// else a bass swap, or a fade for very short mixes.
pub fn mix_style(core: &crate::player::Core, to: usize, bars: f64, style: &str) -> crate::audio::engine::MixStyle {
    use crate::audio::engine::MixStyle;
    if style != "auto" {
        return MixStyle::parse(style);
    }
    let e = core.engine.lock();
    let stems = e.decks[to].stems.is_some() && e.decks[1 - to].stems.is_some();
    if stems && bars >= 4.0 { MixStyle::Stems } else if bars >= 2.0 { MixStyle::BassSwap } else { MixStyle::Fade }
}

#[tauri::command]
pub fn mix_cancel(core: S<'_>) {
    core.engine.lock().abort_transition();
}

/// Start recording the master output. Returns the file path.
#[tauri::command]
pub fn record_start(core: S<'_>) -> R<String> {
    core.record_start().map_err(err)
}

/// Stop recording; returns (path, seconds).
#[tauri::command]
pub fn record_stop(core: S<'_>) -> R<(String, f64)> {
    core.record_stop().map_err(err)
}

/// Beat-grid edit (see Core::edit_grid). Returns the new (bpm, offset).
#[tauri::command]
pub fn deck_grid(core: S<'_>, deck: usize, action: String, value: Option<f64>) -> R<(f64, f64)> {
    core.edit_grid(check_deck(deck)?, &action, value.unwrap_or(0.0)).ok_or_else(|| "no beat grid on this deck yet".into())
}

// ---------- sampler ----------

#[tauri::command]
pub fn pad_trigger(core: S<'_>, pad: usize) {
    core.engine.lock().pad_press(pad)
}

/// Let go of a pad (hold-mode pads stop).
#[tauri::command]
pub fn pad_release(core: S<'_>, pad: usize) {
    core.engine.lock().pad_release(pad)
}

#[tauri::command]
pub fn pad_capture(core: S<'_>, deck: usize, pad: usize, beats: Option<f64>) -> R<String> {
    let r = core.capture_loop(check_deck(deck)?, pad, beats.unwrap_or(4.0)).map_err(err)?;
    core.save_pads();
    Ok(r)
}

#[tauri::command]
pub fn pad_load(core: S<'_>, pad: usize, song: Song) {
    core.pad_load_song(pad, song)
}

/// Load an audio file (its first minute) onto a pad.
#[tauri::command]
pub fn pad_load_file(core: S<'_>, pad: usize, path: String) {
    core.pad_load_file(pad, std::path::PathBuf::from(path))
}

#[tauri::command]
pub fn pad_clear(core: S<'_>, pad: usize) {
    let old = core.engine.lock().pad_clear(pad);
    drop(old);
    core.save_pads();
}

#[tauri::command]
pub fn pad_gain(core: S<'_>, pad: usize, gain: f32) {
    core.engine.lock().pad_gain(pad, gain);
    core.save_pads();
}

#[derive(Deserialize)]
pub struct PadEdit {
    name: Option<String>,
    mode: Option<crate::audio::sampler::PadMode>,
    start: Option<f64>,
    end: Option<f64>,
    gain: Option<f32>,
}

/// Rename a pad, change its mode, trim it or set its volume.
#[tauri::command]
pub fn pad_edit(core: S<'_>, pad: usize, edit: PadEdit) {
    core.engine.lock().pad_edit(pad, edit.name, edit.mode, edit.start, edit.end, edit.gain);
    core.save_pads();
}

/// Move a pad onto another (they swap places).
#[tauri::command]
pub fn pad_swap(core: S<'_>, a: usize, b: usize) {
    core.engine.lock().pad_swap(a, b);
    core.save_pads();
}

/// A pad's waveform (peak per bin, 0..255) for the trim editor.
#[tauri::command]
pub fn pad_peaks(core: S<'_>, pad: usize, bins: Option<usize>) -> Vec<u8> {
    let s = core.engine.lock().pads.get(pad).and_then(|p| p.sample.clone());
    s.map(|s| s.peaks(bins.unwrap_or(240).clamp(16, 2000))).unwrap_or_default()
}

/// Quantise pad starts: 0 = off, 1 = next beat, 4 = next bar.
#[tauri::command]
pub fn pad_quant(core: S<'_>, beats: u32) {
    core.engine.lock().pad_quant = match beats {
        0 => 0,
        4 => 4,
        _ => 1,
    };
}

/// The bank on screen (a controller's sampler pads play it).
#[tauri::command]
pub fn pad_bank(core: S<'_>, bank: usize) {
    core.pad_bank.store(bank.min(crate::audio::sampler::BANKS - 1), std::sync::atomic::Ordering::Relaxed);
}

#[tauri::command]
pub fn pads_stop(core: S<'_>) {
    core.engine.lock().pads_stop()
}

/// The first bank back to the built-in sounds.
#[tauri::command]
pub fn pads_reset(core: S<'_>) {
    core.engine.lock().load_builtin_pads();
    core.save_pads();
}

// ---------- MIDI ----------

#[derive(Serialize)]
pub struct MidiStatus {
    devices: Vec<(String, Option<&'static str>)>,
    bindings: HashMap<String, crate::midi::Binding>,
    learning: Option<(String, u8)>,
    actions: Vec<(&'static str, &'static str, bool)>,
}

#[tauri::command]
pub fn midi_status(core: S<'_>) -> MidiStatus {
    let st = core.midi.lock();
    MidiStatus { devices: st.devices.clone(), bindings: st.user.clone(), learning: st.learning.clone(), actions: crate::midi::ACTIONS.to_vec() }
}

#[tauri::command]
pub fn midi_learn(core: S<'_>, action: Option<String>, deck: u8) {
    core.midi.lock().learning = action.map(|a| (a, deck));
}

#[tauri::command]
pub fn midi_clear(core: S<'_>, action: String, deck: u8) {
    let mut st = core.midi.lock();
    st.user.retain(|_, b| !(b.action == action && b.deck == deck));
    crate::midi::save_user(&st.user);
}

#[tauri::command]
pub fn midi_invert(core: S<'_>, key: String, invert: bool) {
    let mut st = core.midi.lock();
    if let Some(b) = st.user.get_mut(&key) {
        b.invert = invert;
    }
    crate::midi::save_user(&st.user);
}

/// Key lock on/off. The stretcher is built here, off the audio thread.
#[tauri::command]
pub fn deck_keylock(core: S<'_>, deck: usize, on: bool) -> R<()> {
    let deck = check_deck(deck)?;
    let rate = core.engine.lock().out_rate;
    let st = on.then(|| Box::new(signalsmith_stretch::Stretch::preset_default(2, rate)));
    let old = core.engine.lock().set_keylock(deck, st);
    drop(old);
    Ok(())
}

#[tauri::command]
pub fn deck_hotcue(core: S<'_>, deck: usize, n: usize, action: Option<String>) -> R<()> {
    core.hotcue(check_deck(deck)?, n, action.as_deref().unwrap_or("press"));
    Ok(())
}

#[tauri::command]
pub fn set_cue_mode(core: S<'_>, split: bool, volume: f32) {
    let mut e = core.engine.lock();
    e.cue_split = split;
    e.cue_volume = volume.clamp(0.0, 1.5);
}

/// Correct a deck's BPM (None = back to the detected value).
#[tauri::command]
pub fn deck_set_bpm(core: S<'_>, deck: usize, bpm: Option<f64>) -> R<()> {
    core.set_deck_bpm(check_deck(deck)?, bpm);
    Ok(())
}

#[tauri::command]
pub fn set_crossfader(core: S<'_>, x: f32) {
    core.engine.lock().set_crossfader(x)
}

/// Raw waveform bytes for a deck: 4 bytes/bin ([peak, low, mid, high]) at WAVE_BINS_PER_SEC.
#[tauri::command]
pub fn get_waveform(core: S<'_>, deck: usize) -> R<tauri::ipc::Response> {
    let a = core.engine.lock().decks[check_deck(deck)?].analysis.clone();
    let bytes = a.map(|a| a.waveform.clone()).unwrap_or_default();
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub async fn tempo_check_songs(core: S<'_>, count: usize, songs: Option<Vec<Song>>) -> R<Vec<crate::player::TempoCheckSong>> {
    let core = core.inner().clone();
    Ok(core.tempo_check_songs(count.clamp(1, 100), songs).await)
}

#[tauri::command]
pub async fn tempo_clip(core: S<'_>, song: Song, at: f64, secs: f64) -> R<tauri::ipc::Response> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || core.tempo_clip(&song, at, secs.clamp(5.0, 60.0)))
        .await
        .map_err(|e| e.to_string())?
        .map(tauri::ipc::Response::new)
        .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn tempo_vote(core: S<'_>, song: Song, detected: f64, chosen: Option<f64>) {
    core.tempo_vote(&song, detected, chosen)
}

#[tauri::command]
pub fn waveform_rate() -> usize {
    WAVE_BINS_PER_SEC
}

// ---------- downloads ----------

/// `quality`: "original" or a bitrate (None: the download quality setting). `target`: the
/// album / playlist they're from (None: single songs).
#[tauri::command]
pub fn download_songs(core: S<'_>, app: tauri::AppHandle, songs: Vec<Song>, quality: Option<String>, target: Option<Target>) -> R<()> {
    let api = core.api.read().clone().ok_or("not connected")?;
    let q = quality.unwrap_or_else(|| core.player.lock().settings.download_quality.clone());
    core.downloads.enqueue(app, api, songs, &q, target);
    Ok(())
}

#[tauri::command]
pub fn list_downloads(core: S<'_>) -> Vec<Entry> {
    core.downloads.list()
}

#[tauri::command]
pub fn download_collections(core: S<'_>) -> Vec<CollectionView> {
    core.downloads.collections()
}

#[tauri::command]
pub fn download_progress(core: S<'_>) -> DlStatus {
    core.downloads.status()
}

#[tauri::command]
pub fn delete_download(core: S<'_>, id: String) -> R<()> {
    core.downloads.delete(&id).map_err(err)
}

#[tauri::command]
pub fn remove_download_collection(core: S<'_>, app: tauri::AppHandle, key: String) {
    core.downloads.remove_collection(&app, &key)
}

#[tauri::command]
pub fn downloads_pause(core: S<'_>, app: tauri::AppHandle, on: bool) {
    let api = core.api.read().clone();
    core.downloads.set_paused(app, api, on)
}

#[tauri::command]
/// Stop downloads: all of them, one collection's (`key`), or one song (`id`).
pub fn downloads_cancel(core: S<'_>, app: tauri::AppHandle, key: Option<String>, id: Option<String>) {
    core.downloads.cancel(&app, key.as_deref(), id.as_deref())
}

/// Clear failed downloads from the list (all, or one).
#[tauri::command]
pub fn downloads_dismiss(core: S<'_>, app: tauri::AppHandle, id: Option<String>) {
    core.downloads.dismiss(&app, id.as_deref())
}

#[tauri::command]
pub fn downloads_retry(core: S<'_>, app: tauri::AppHandle, id: Option<String>) -> R<()> {
    let api = core.api.read().clone().ok_or("not connected")?;
    core.downloads.retry(app, api, id.as_deref());
    Ok(())
}

#[tauri::command]
/// Returns how many songs are to download.
pub async fn download_collection_quality(core: S<'_>, app: tauri::AppHandle, key: String, quality: String) -> R<usize> {
    let api = core.api.read().clone().ok_or("not connected")?;
    let dl = core.downloads.clone();
    dl.set_quality(app, api, &key, &quality).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn download_collection_sync(core: S<'_>, key: String, on: bool) {
    core.downloads.set_sync(&key, on)
}

/// Bring synced playlists up to date; returns how many songs were added.
#[tauri::command]
pub async fn downloads_sync(core: S<'_>, app: tauri::AppHandle) -> R<usize> {
    let api = core.api.read().clone().ok_or("not connected")?;
    let dl = core.downloads.clone();
    dl.sync(app, api).await.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn downloads_storage(core: S<'_>) -> Storage {
    core.downloads.storage()
}

#[tauri::command]
pub fn download_cover_ids(core: S<'_>) -> Vec<String> {
    core.downloads.cover_ids()
}

#[tauri::command]
pub fn downloads_dir(core: S<'_>) -> String {
    core.downloads.root.display().to_string()
}

// ---------- network / quality ----------

#[tauri::command]
pub fn network_state() -> crate::netstate::NetView {
    crate::netstate::view()
}

#[tauri::command]
pub fn set_offline_mode(core: S<'_>, on: bool) {
    core.set_offline_mode(on)
}

#[tauri::command]
pub fn set_stream_quality(core: S<'_>, quality: String) {
    core.set_stream_quality(&quality)
}

#[tauri::command]
pub fn set_download_quality(core: S<'_>, quality: String) {
    core.set_download_quality(&quality)
}

// ---------- local library ----------

#[derive(Serialize)]
pub struct LocalStatus {
    folders: Vec<String>,
    scanning: bool,
    done: usize,
    total: usize,
    tracks: usize,
}

#[tauri::command]
pub fn local_status(core: S<'_>) -> LocalStatus {
    let l = &core.local;
    LocalStatus {
        folders: l.folders().iter().map(|p| p.display().to_string()).collect(),
        scanning: l.scanning.load(std::sync::atomic::Ordering::Relaxed),
        done: l.done.load(std::sync::atomic::Ordering::Relaxed),
        total: l.total.load(std::sync::atomic::Ordering::Relaxed),
        tracks: l.track_count(),
    }
}

/// Replace the folder list and rescan in the background.
#[tauri::command]
pub fn local_set_folders(core: S<'_>, folders: Vec<String>) {
    core.local.set_folders(folders.into_iter().map(std::path::PathBuf::from).collect());
    local_rescan(core);
}

#[tauri::command]
pub fn local_rescan(core: S<'_>) {
    let core = core.inner().clone();
    std::thread::spawn(move || {
        let app = core.app.clone();
        core.local.scan(|done, total| {
            use tauri::Emitter;
            let _ = app.emit("local-scan", serde_json::json!({ "done": done, "total": total }));
        });
        use tauri::Emitter;
        let _ = core.app.emit("local-changed", ());
    });
}

#[tauri::command]
pub fn local_albums(core: S<'_>, sort: Option<String>) -> Value {
    core.local.albums(sort.as_deref().unwrap_or("alphabeticalByName"))
}

#[tauri::command]
pub fn local_album(core: S<'_>, id: String) -> R<Value> {
    core.local.album(&id).ok_or_else(|| "album not found".into())
}

#[tauri::command]
pub fn local_artists(core: S<'_>) -> Value {
    core.local.artists()
}

#[tauri::command]
pub fn local_artist(core: S<'_>, id: String) -> R<Value> {
    core.local.artist(&id).ok_or_else(|| "artist not found".into())
}

#[tauri::command]
pub fn local_tracks(core: S<'_>) -> Value {
    core.local.tracks()
}

#[tauri::command]
pub fn local_search(core: S<'_>, q: String) -> Value {
    core.local.search(&q)
}

// ---------- theming ----------

fn wal_dir() -> std::path::PathBuf {
    dirs::cache_dir().unwrap_or_default().join("wal")
}

/// Pywal palette (~/.cache/wal/colors.json) plus its mtime so the UI can follow `wal` re-runs.
#[tauri::command]
pub fn read_pywal() -> R<Value> {
    let path = wal_dir().join("colors.json");
    let bytes = std::fs::read(&path).map_err(|_| "Pywal colours not found (~/.cache/wal/colors.json). Run `wal -i <image>` first.".to_string())?;
    let mut v: Value = serde_json::from_slice(&bytes).map_err(err)?;
    let mtime = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    v["mtime"] = mtime.into();
    Ok(v)
}

/// The current Pywal wallpaper, for the optional blurred-wallpaper background.
/// Only ever reads the file Pywal itself points at.
#[tauri::command]
pub fn pywal_wallpaper() -> R<tauri::ipc::Response> {
    let v = read_pywal()?;
    let path = v.get("wallpaper").and_then(Value::as_str).ok_or("no wallpaper in Pywal colours")?;
    let bytes = std::fs::read(path).map_err(|e| format!("couldn't read wallpaper: {e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Lets the dev control hook (SKYLARK_CTL) report back into the log.
#[tauri::command]
pub fn dev_log(msg: String) {
    if cfg!(debug_assertions) || std::env::var_os("SKYLARK_CTL").is_some() {
        eprintln!("[ui] {msg}");
    }
}

// ---------- lyrics ----------

#[tauri::command]
pub async fn lyrics(core: S<'_>, song: Song, online: bool, refresh: Option<bool>) -> R<crate::lyrics::Lyrics> {
    let core = core.inner().clone();
    Ok(crate::lyrics::get(&core, &song, online, refresh.unwrap_or(false)).await)
}

// ---------- sharing & casting ----------

#[tauri::command]
pub fn share_start(core: S<'_>) -> R<crate::share::ShareStatus> {
    crate::share::start(core.inner()).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn share_stop(core: S<'_>) {
    crate::share::stop(core.inner())
}

#[tauri::command]
pub fn share_status(core: S<'_>) -> crate::share::ShareStatus {
    crate::share::status(core.inner())
}

#[tauri::command]
pub fn share_set_perms(core: S<'_>, perms: crate::share::Perms) {
    crate::share::set_perms(core.inner(), perms)
}

#[tauri::command]
pub async fn cast_discover(core: S<'_>) -> R<Vec<crate::cast::Device>> {
    let core = core.inner().clone();
    tauri::async_runtime::spawn_blocking(move || crate::cast::discover(&core, std::time::Duration::from_millis(2500)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

/// Test runs only (SKYLARK_DEBUG_DIR set): run the Sendspin server without a Cast device.
/// Returns its URL (what the receiver is told to connect to).
#[tauri::command]
pub fn debug_sendspin(core: S<'_>, on: bool, lead: Option<f32>) -> R<Option<String>> {
    if std::env::var_os("SKYLARK_DEBUG_DIR").is_none() {
        return Err("only in test runs".into());
    }
    crate::sendspin::debug(core.inner(), on, lead).map_err(|e| format!("{e:#}"))
}

/// Test runs only (SKYLARK_DEBUG_DIR set): run the cast video without a TV. Returns the
/// playlist URL.
#[tauri::command]
pub fn debug_cast_video(core: S<'_>, on: bool) -> R<Option<String>> {
    if std::env::var_os("SKYLARK_DEBUG_DIR").is_none() {
        return Err("only in test runs".into());
    }
    static V: parking_lot::Mutex<Option<crate::castvideo::Video>> = parking_lot::Mutex::new(None);
    let mut v = V.lock();
    *v = None;
    if !on {
        return Ok(None);
    }
    let base = crate::share::ensure_server(core.inner()).map_err(|e| format!("{e:#}"))?;
    let _hold = crate::livestream::Hub::hold(core.inner());
    std::mem::forget(_hold);
    *v = Some(crate::castvideo::start(core.inner(), &base.origin, &base.token, Some(format!("{}/?k={}", base.origin, base.token))).map_err(|e| format!("{e:#}"))?);
    Ok(Some(format!("{}/hls/{}/live.m3u8", base.origin, base.token)))
}

#[tauri::command]
pub fn cast_start(core: S<'_>, id: String, mute_local: bool) -> R<()> {
    crate::cast::start(core.inner(), &id, mute_local).map_err(|e| format!("{e:#}"))
}

/// Music Assistant: signed in?, and a server found on the network to suggest.
#[tauri::command]
pub async fn ma_status(find: bool) -> crate::ma::MaStatus {
    tauri::async_runtime::spawn_blocking(move || {
        let mut s = crate::ma::status();
        if find && !s.connected {
            if let Some((url, name)) = crate::ma::find(std::time::Duration::from_millis(2500)) {
                s.found = Some(url);
                s.found_name = Some(name);
            }
        }
        s
    })
    .await
    .unwrap_or_default()
}

#[tauri::command]
pub async fn ma_login(url: String, username: String, password: String) -> R<crate::ma::MaStatus> {
    tauri::async_runtime::spawn_blocking(move || crate::ma::login(&url, &username, &password).map_err(|e| format!("{e:#}")))
        .await
        .map_err(|e| e.to_string())?
}

/// Sign in to Music Assistant in the browser (any of its sign-in methods, Home Assistant too).
#[tauri::command]
pub async fn ma_login_browser(url: String) -> R<crate::ma::MaStatus> {
    tauri::async_runtime::spawn_blocking(move || crate::ma::login_browser(&url).map_err(|e| format!("{e:#}")))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn ma_login_cancel() {
    crate::ma::cancel_browser_login();
}

#[tauri::command]
pub async fn ma_logout() {
    let _ = tauri::async_runtime::spawn_blocking(crate::ma::logout).await;
}

#[tauri::command]
pub fn cast_stop(core: S<'_>) {
    crate::cast::stop(core.inner())
}

#[tauri::command]
pub fn cast_status(core: S<'_>) -> crate::cast::CastStatus {
    core.cast.status()
}

#[tauri::command]
pub fn cast_volume(core: S<'_>, volume: f32) {
    crate::cast::set_volume(core.inner(), volume)
}

#[tauri::command]
pub fn cast_mute_local(core: S<'_>, on: bool) {
    crate::cast::set_mute_local(core.inner(), on)
}

#[tauri::command]
pub fn radio_station(core: S<'_>) {
    core.radio_station()
}

#[tauri::command]
pub fn set_radio(core: S<'_>, on: bool) {
    core.set_radio(on)
}

#[tauri::command]
pub fn set_cast_video(core: S<'_>, on: bool) {
    core.set_cast_video(on)
}

#[tauri::command]
pub fn set_cast_smooth(core: S<'_>, on: bool) {
    core.set_cast_smooth(on)
}

/// Open a web page in the default browser (https only).
#[tauri::command]
pub fn open_url(url: String) -> R<()> {
    if !url.starts_with("https://") {
        return Err("only https links".into());
    }
    #[cfg(target_os = "linux")]
    let r = std::process::Command::new("xdg-open").arg(&url).spawn();
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", &url]).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(&url).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn cast_resync(core: S<'_>) {
    crate::cast::resync(core.inner())
}

// ---------- stems ----------

#[derive(Serialize)]
pub struct StemsInfo {
    model_ready: bool,
    model_bytes: u64,
    cache_bytes: u64,
    jobs: Vec<crate::player::StemJobView>,
}

#[tauri::command]
pub fn stems_info(core: S<'_>) -> StemsInfo {
    use crate::audio::stems;
    StemsInfo { model_ready: stems::model_ready(), model_bytes: stems::MODEL_BYTES, cache_bytes: stems::cache_bytes(), jobs: core.stems.lock().jobs.clone() }
}

/// This computer, and what Auto picks for Parallel separations on it right now.
#[derive(Serialize)]
pub struct StemsMachine {
    threads: usize,
    memory_gb: Option<f64>,
    free_gb: Option<f64>,
    background: usize,
    asked: usize,
    /// The GPU interface this build uses ("" if none), and where stems and beat tracking last
    /// ran ("GPU (WebGPU)", "CPU"; None until first used).
    gpu_api: &'static str,
    stems_on: Option<String>,
    beats_on: Option<String>,
}

#[tauri::command]
pub fn stems_machine() -> StemsMachine {
    let mem = crate::audio::stems::memory_mb();
    let (background, asked) = crate::player::stem_auto_workers();
    StemsMachine {
        threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
        memory_gb: mem.map(|(t, _)| t as f64 / 1024.0),
        free_gb: mem.map(|(_, a)| a as f64 / 1024.0),
        background,
        asked,
        gpu_api: crate::gpu::api_name(),
        stems_on: crate::gpu::last().0.map(|b| b.label()),
        beats_on: crate::gpu::last().1.map(|b| b.label()),
    }
}

/// Download the separation model, emitting `stems-model` progress events ([got, total]).
#[tauri::command]
pub async fn stems_download_model(app: tauri::AppHandle) -> R<()> {
    use tauri::Emitter;
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = std::time::Instant::now();
        crate::audio::stems::download_model(|got, total| {
            if last.elapsed().as_millis() > 200 || got == total {
                last = std::time::Instant::now();
                let _ = app.emit("stems-model", (got, total));
            }
        })
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn stems_separate(core: S<'_>, deck: usize) -> R<()> {
    core.stems_separate(check_deck(deck)?).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn stems_cancel(core: S<'_>, song_id: String) {
    core.stems_cancel(&song_id)
}

#[tauri::command]
pub fn deck_stem(core: S<'_>, deck: usize, stem: usize, gain: f32) -> R<()> {
    core.engine.lock().set_stem(check_deck(deck)?, stem, gain);
    Ok(())
}

#[tauri::command]
pub fn stems_clear_cache() {
    crate::audio::stems::clear_cache()
}

/// Known BPM / key for a list of songs (for the DJ-mode columns in track lists).
#[tauri::command]
pub fn track_info(core: S<'_>, ids: Vec<String>) -> std::collections::HashMap<String, crate::player::TrackInfoView> {
    core.track_info_for(&ids)
}

/// Detect BPM / key for these songs in the background (emits `analyse` progress).
#[tauri::command]
pub fn analyse_songs(core: S<'_>, songs: Vec<Song>) {
    core.analyse_songs(songs)
}

#[tauri::command]
pub fn analyse_cancel(core: S<'_>) {
    core.analyse_cancel()
}

/// How many cached BPM / key results came from an older detector.
#[tauri::command]
pub fn analysis_outdated(core: S<'_>) -> usize {
    core.outdated_analysis()
}

/// Analyse those again with the current detector (in the background; you start it).
#[tauri::command]
pub fn update_library_analysis(core: S<'_>) {
    core.upgrade_library_analysis()
}

/// Adjust (or with null, reset) the next Auto DJ transition.
#[tauri::command]
pub fn automix_override(core: S<'_>, o: Option<crate::player::MixOverride>) {
    core.set_mix_override(o)
}

/// The UI reports whether its window is visible and a visualiser is showing, so the
/// engine updates (and the spectrum work) can slow down or stop when nobody's looking.
#[tauri::command]
pub fn ui_demand(visible: bool, viz: bool) {
    use std::sync::atomic::Ordering;
    crate::player::UI_VISIBLE.store(visible, Ordering::Relaxed);
    crate::player::UI_VIZ.store(viz, Ordering::Relaxed);
}

#[tauri::command]
pub fn set_hires_out(core: S<'_>, on: bool) {
    core.set_hires_out(on)
}

#[tauri::command]
pub fn set_use_gpu(core: S<'_>, on: bool) {
    core.set_use_gpu(on)
}

#[tauri::command]
pub fn set_stems_auto(core: S<'_>, on: bool) {
    core.set_stems_auto(on)
}

#[tauri::command]
pub fn set_stems_parallel(core: S<'_>, n: u32) {
    core.set_stems_parallel(n)
}

// ---------- genres ----------

/// For sorting and grouping genre names in the UI: each one's tree sort key, family and style.
#[tauri::command]
pub fn genre_info(genres: Vec<String>) -> std::collections::BTreeMap<String, (String, Option<String>, Option<String>)> {
    crate::genres::describe(&genres)
}

/// How far each of `genres` is from the picked `seed` (0 the pick and everything under it … 4 unrelated).
#[tauri::command]
pub fn genre_distances(seed: String, genres: Vec<String>) -> Vec<u8> {
    genres.iter().map(|g| crate::genres::spread(&seed, g)).collect()
}

/// Songs to browse for a picked genre (narrow or wide): every library genre within `width`
/// of it, closest first. Returns the songs (each once, however many of the genres it's in)
/// and whether the list was cut short: past `limit` tagged entries, each genre gives a share.
#[tauri::command]
pub async fn genre_songs(core: S<'_>, genre: String, width: u8, limit: Option<usize>) -> R<(Vec<Song>, bool)> {
    let api = core.api.read().clone().ok_or("sign in to a server first")?;
    let limit = limit.unwrap_or(15_000).clamp(50, 40_000);
    let all = api.get("getGenres", &[]).await.map_err(err)?;
    let mut list: Vec<(String, usize, u8)> = all
        .pointer("/genres/genre")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|g| {
                    let name = g["value"].as_str()?.to_string();
                    let count = g["songCount"].as_u64().unwrap_or(0) as usize;
                    let d = crate::genres::spread(&genre, &name);
                    (count > 0 && d <= width).then_some((name, count, d))
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by(|a, b| a.2.cmp(&b.2).then(b.1.cmp(&a.1)));
    let total: usize = list.iter().map(|g| g.1).sum();
    let share = if total > limit { limit as f64 / total as f64 } else { 1.0 };
    let fetches = list.iter().map(|(name, count, _)| {
        let want = ((*count as f64 * share).ceil() as usize).clamp(1, *count);
        let api = api.clone();
        let name = name.clone();
        async move {
            // The server pages genre listings at 500.
            let mut out: Vec<Value> = Vec::new();
            while out.len() < want {
                let p = vec![("genre".to_string(), name.clone()), ("count".to_string(), (want - out.len()).min(500).to_string()), ("offset".to_string(), out.len().to_string())];
                let Some(page) = api.get("getSongsByGenre", &p).await.ok().and_then(|r| r.pointer("/songsByGenre/song").and_then(Value::as_array).cloned()) else { break };
                if page.is_empty() {
                    break;
                }
                out.extend(page);
            }
            out
        }
    });
    let mut seen = std::collections::HashSet::new();
    let songs: Vec<Song> = futures_util::future::join_all(fetches)
        .await
        .into_iter()
        .flatten()
        .filter_map(|v| serde_json::from_value::<Song>(v).ok())
        .filter(|s| seen.insert(s.id.clone()))
        .collect();
    Ok((songs, total > limit))
}

/// Build and play a mix (smooth running order) from the library genres within `width` of `genre`, closer genres
/// weighted up, and keep Auto DJ's radio inside them while it plays.
#[tauri::command]
pub async fn genre_mix(core: S<'_>, genre: String, width: u8, size: Option<usize>) -> R<Vec<Song>> {
    use rand::seq::SliceRandom;
    let api = core.api.read().clone().ok_or("sign in to a server first")?;
    let size = size.unwrap_or(300).clamp(20, 2000);
    let all = api.get("getGenres", &[]).await.map_err(err)?;
    let list: Vec<(String, f64, u8)> = all
        .pointer("/genres/genre")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|g| {
                    let name = g["value"].as_str()?.to_string();
                    let count = g["songCount"].as_f64().unwrap_or(0.0);
                    let d = crate::genres::spread(&genre, &name);
                    (count > 0.0 && d <= width).then_some((name, count, d))
                })
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() {
        return Err(format!("no songs tagged with a genre near \"{genre}\""));
    }
    // Closer genres get more of the mix than their size alone would give them.
    let pull = |d: u8| [1.0, 0.6, 0.35, 0.2, 0.1][d.min(4) as usize];
    let weight: f64 = list.iter().map(|(_, c, d)| c.sqrt() * pull(*d)).sum();
    let fetches = list.iter().map(|(name, count, d)| {
        let want = ((size as f64 * 1.3 * count.sqrt() * pull(*d) / weight).ceil() as usize).clamp(1, 500).min(*count as usize);
        let api = api.clone();
        let name = name.clone();
        async move {
            let p = vec![("genre".to_string(), name), ("size".to_string(), want.to_string())];
            api.get("getRandomSongs", &p).await.ok().and_then(|r| r.pointer("/randomSongs/song").cloned())
        }
    });
    let mut seen = std::collections::HashSet::new();
    let mut songs: Vec<Song> = futures_util::future::join_all(fetches)
        .await
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_array().cloned())
        .flatten()
        .filter_map(|v| serde_json::from_value::<Song>(v).ok())
        .filter(|s| seen.insert(s.id.clone()))
        .collect();
    songs.shuffle(&mut rand::thread_rng());
    songs.truncate(size);
    let songs = core.flow_order(songs);
    if songs.is_empty() {
        return Ok(songs);
    }
    // Play it with Auto DJ on, then keep Auto DJ's radio inside these genres.
    core.play_queue(songs.clone(), 0, false);
    core.set_auto(true);
    let genres = list.into_iter().map(|(n, _, _)| n).collect();
    core.set_genre_focus(Some(crate::player::GenreFocus { seed: genre, width, genres }));
    Ok(songs)
}

/// Play `songs` (an era's worth, picked by the Eras page) as a mix: smooth running order,
/// Auto DJ on, and its radio kept to `albums` (the albums released in that period).
#[tauri::command]
pub fn era_mix(core: S<'_>, songs: Vec<Song>, label: String, albums: Vec<String>) -> R<Vec<Song>> {
    let songs = core.flow_order(songs);
    if songs.is_empty() {
        return Err("no songs from that period".into());
    }
    core.play_queue(songs.clone(), 0, false);
    core.set_auto(true);
    let album_count = albums.len();
    core.set_era_focus(Some(crate::player::EraFocus { label, albums, album_count }));
    Ok(songs)
}

#[tauri::command]
pub fn clear_era_focus(core: S<'_>) {
    core.set_era_focus(None)
}

#[tauri::command]
pub fn clear_genre_focus(core: S<'_>) {
    core.set_genre_focus(None)
}
