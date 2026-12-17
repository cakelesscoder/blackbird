//! Radio: when Auto DJ reaches the end of the queue, keep going with songs that
//! fit what's been playing.
//!
//! Candidates come from the artist graph: the same artist, similar artists, and
//! artists similar to *those* (Navidrome's similar-artist lists, which only
//! include artists in the library). Every candidate is scored on how closely
//! it's related, how many genres it shares with the last few tracks, and how
//! close its tempo and era are. Anything sharing no genre with the station is
//! dropped unless it's the same or a directly similar artist, which keeps a
//! Gorillaz station from wandering off into nu-metal. The picks are then ordered
//! so tempos change gradually, which gives the Auto DJ easier mixes.

use std::collections::{HashMap, HashSet};

use rand::Rng;
use serde_json::Value;

use crate::player::{Core, Song};

/// Songs per radio batch (radio tops the queue up again before it runs low).
const PICKS: usize = 25;

fn songs(v: Option<&Value>) -> Vec<Song> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| serde_json::from_value::<Song>(s.clone()).ok()).collect())
        .unwrap_or_default()
}

fn s<'a>(song: &'a Song, k: &str) -> Option<&'a str> {
    song.extra.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

/// All of a song's genres, lower-cased ("genres" list from OpenSubsonic, else "genre").
pub fn genres(song: &Song) -> HashSet<String> {
    let mut g: HashSet<String> = song
        .extra
        .get("genres")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x["name"].as_str()).map(|n| n.trim().to_lowercase()).collect())
        .unwrap_or_default();
    if let Some(one) = s(song, "genre") {
        for part in one.split([';', '/', ',']) {
            let p = part.trim().to_lowercase();
            if !p.is_empty() {
                g.insert(p);
            }
        }
    }
    g
}

fn year(song: &Song) -> Option<i64> {
    song.extra.get("year").and_then(Value::as_i64).filter(|y| *y > 1900)
}

/// How a candidate is related to the station.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Rel {
    SameArtist,
    /// The server's track-level "similar songs" (Last.fm / ListenBrainz behind Navidrome).
    SimilarSong,
    Similar,
    TwoHops,
    Genre,
}

impl Rel {
    fn weight(self) -> f64 {
        match self {
            // The artist's own songs are an easy pick, so they only just lead: a station that
            // leans on them sounds like a shuffled discography.
            Rel::SameArtist => 0.8,
            Rel::SimilarSong => 0.95,
            Rel::Similar => 0.85,
            Rel::TwoHops => 0.55,
            Rel::Genre => 0.3,
        }
    }
}

type Q = Vec<(String, String)>;
fn q(pairs: &[(&str, String)]) -> Q {
    pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect()
}

async fn top_songs(api: &crate::subsonic::Subsonic, name: &str, n: usize) -> Vec<Song> {
    let got = match api.get("getTopSongs", &q(&[("artist", name.to_string()), ("count", n.to_string())])).await {
        Ok(r) => songs(r.pointer("/topSongs/song")),
        Err(_) => Vec::new(),
    };
    if !got.is_empty() {
        return got;
    }
    // No Last.fm top list: any of their songs in the library.
    let lname = name.to_lowercase();
    match api.get("search3", &q(&[("query", name.to_string()), ("songCount", "20".into()), ("artistCount", "0".into()), ("albumCount", "0".into())])).await {
        Ok(r) => songs(r.pointer("/searchResult3/song")).into_iter().filter(|x| x.artist.as_deref().map(str::to_lowercase) == Some(lname.clone())).collect(),
        Err(_) => Vec::new(),
    }
}

/// The server's songs similar to this one (empty if it has no similarity data).
async fn similar_songs(api: &crate::subsonic::Subsonic, id: &str, n: usize) -> Vec<Song> {
    match api.get("getSimilarSongs", &q(&[("id", id.to_string()), ("count", n.to_string())])).await {
        Ok(r) => songs(r.pointer("/similarSongs/song")),
        Err(_) => Vec::new(),
    }
}

async fn similar_artists(api: &crate::subsonic::Subsonic, artist_id: &str, n: usize) -> Vec<(String, String)> {
    match api.get("getArtistInfo2", &q(&[("id", artist_id.to_string()), ("count", n.to_string())])).await {
        Ok(r) => r
            .pointer("/artistInfo2/similarArtist")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|x| Some((x["id"].as_str()?.to_string(), x["name"].as_str()?.to_string()))).collect())
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

async fn candidates(core: &Core, seed: &Song, profile: &HashSet<String>) -> Vec<(Song, Rel)> {
    let mut out: Vec<(Song, Rel)> = Vec::new();
    let local = seed.id.starts_with("lt-") || seed.extra.get("local").and_then(Value::as_bool) == Some(true);
    let api = core.api.read().clone();
    match api.filter(|_| !local) {
        Some(api) => {
            out.extend(similar_songs(&api, &seed.id, 25).await.into_iter().map(|x| (x, Rel::SimilarSong)));
            if let Some(artist) = &seed.artist {
                out.extend(top_songs(&api, artist, 10).await.into_iter().map(|x| (x, Rel::SameArtist)));
            }
            if let Some(aid) = s(seed, "artistId") {
                let near = similar_artists(&api, aid, 8).await;
                let mut seen: HashSet<String> = near.iter().map(|(id, _)| id.clone()).collect();
                seen.insert(aid.to_string());
                for (_, name) in &near {
                    out.extend(top_songs(&api, name, 6).await.into_iter().map(|x| (x, Rel::Similar)));
                }
                // One more step out along the graph, from the closest few.
                for (id, _) in near.iter().take(3) {
                    for (id2, name2) in similar_artists(&api, id, 5).await {
                        if seen.insert(id2) {
                            out.extend(top_songs(&api, &name2, 4).await.into_iter().map(|x| (x, Rel::TwoHops)));
                        }
                    }
                }
            }
            // Genre neighbours: songs from the station's genres, by anyone, so it can reach past
            // what the similarity data knows (a lot more of them if the graph came up short).
            {
                use rand::seq::SliceRandom;
                let mut gs: Vec<&String> = profile.iter().collect();
                gs.shuffle(&mut rand::thread_rng());
                let (n, size) = if out.len() < 40 { (3, "25") } else { (2, "12") };
                for g in gs.into_iter().take(n) {
                    if let Ok(r) = api.get("getRandomSongs", &q(&[("genre", g.clone()), ("size", size.into())])).await {
                        out.extend(songs(r.pointer("/randomSongs/song")).into_iter().map(|x| (x, Rel::Genre)));
                    }
                }
            }
        }
        None => {
            let all = songs(Some(&core.local.tracks()));
            let artist = seed.artist.clone().unwrap_or_default().to_lowercase();
            for t in all {
                if !artist.is_empty() && t.artist.as_deref().map(str::to_lowercase).as_deref() == Some(artist.as_str()) {
                    out.push((t, Rel::SameArtist));
                } else if !genres(&t).is_disjoint(profile) {
                    out.push((t, Rel::Genre));
                }
            }
        }
    }
    out
}

/// Pick the next stretch of radio for a station that has recently played `recent`
/// (oldest first; the last one is playing now).
pub async fn pick(core: &Core, recent: &[Song], queued: &HashSet<String>, bpms: &HashMap<String, f64>) -> Vec<Song> {
    let Some(seed) = recent.last() else { return Vec::new() };
    let profile: HashSet<String> = station_genres(recent).keys().cloned().collect();
    let mut cands = candidates(core, seed, &profile).await;
    // A station built around several artists (a compilation, a collaboration album): look out
    // from one of the others too, so it isn't all one artist's neighbourhood.
    let others: Vec<&Song> = {
        let me = seed.artist.as_deref().map(str::to_lowercase);
        let mut seen = HashSet::new();
        recent.iter().filter(|s| s.artist.as_deref().map(str::to_lowercase) != me && s.artist.as_ref().is_some_and(|a| seen.insert(a.to_lowercase()))).collect()
    };
    if !others.is_empty() {
        let other = others[rand::thread_rng().gen_range(0..others.len())];
        cands.extend(candidates(core, other, &profile).await);
    }
    // Each song of the station has its own neighbourhood (an album's ballad and its single
    // lead different places): similar songs for up to four more of them, spread through it.
    let rest: Vec<&Song> = recent.iter().filter(|r| r.id != seed.id).collect();
    let local = |x: &Song| x.id.starts_with("lt-") || x.extra.get("local").and_then(Value::as_bool) == Some(true);
    let api = core.api.read().clone();
    if let Some(api) = api {
        let n = rest.len().min(4);
        for k in 0..n {
            let x = rest[k * rest.len() / n];
            if !local(x) {
                cands.extend(similar_songs(&api, &x.id, 12).await.into_iter().map(|s| (s, Rel::SimilarSong)));
            }
        }
    }
    // A genre mix is playing (and what's on is still part of it): stay inside its genres.
    let focus = core.player.lock().genre_focus.clone();
    if let Some(f) = focus {
        let inside: HashSet<String> = f.genres.iter().map(|g| crate::genres::norm(g)).collect();
        let fits = |s: &Song| genres(s).iter().any(|g| inside.contains(&crate::genres::norm(g)));
        if fits(seed) {
            let api = core.api.read().clone();
            if let Some(api) = api {
                let mut gs = f.genres.clone();
                {
                    use rand::seq::SliceRandom;
                    gs.shuffle(&mut rand::thread_rng());
                }
                for g in gs.into_iter().take(6) {
                    if let Ok(r) = api.get("getRandomSongs", &q(&[("genre", g), ("size", "20".into())])).await {
                        cands.extend(songs(r.pointer("/randomSongs/song")).into_iter().map(|x| (x, Rel::Genre)));
                    }
                }
            }
            cands.retain(|(s, _)| fits(s));
        }
    }
    // An era mix: songs from albums released in that period (a few of them, picked at random).
    let era = core.player.lock().era_focus.clone();
    if let Some(f) = era.filter(|f| !f.albums.is_empty()) {
        let album_of = |s: &Song| s.extra.get("albumId").and_then(Value::as_str).map(str::to_string);
        let inside: HashSet<&str> = f.albums.iter().map(String::as_str).collect();
        if album_of(seed).is_some_and(|a| inside.contains(a.as_str())) {
            let api = core.api.read().clone();
            if let Some(api) = api {
                let picks: Vec<String> = {
                    use rand::seq::SliceRandom;
                    f.albums.choose_multiple(&mut rand::thread_rng(), 8).cloned().collect()
                };
                for id in picks {
                    if let Ok(r) = api.get("getAlbum", &q(&[("id", id)])).await {
                        cands.extend(songs(r.pointer("/album/song")).into_iter().map(|x| (x, Rel::Genre)));
                    }
                }
            }
            cands.retain(|(s, _)| album_of(s).is_some_and(|a| inside.contains(a.as_str())));
        }
    }
    rank(cands, recent, queued, bpms, &mut rand::thread_rng())
}

/// The station's genre profile, weighted towards what's playing now.
fn station_genres(recent: &[Song]) -> HashMap<String, f64> {
    let mut gweight: HashMap<String, f64> = HashMap::new();
    for (i, s) in recent.iter().enumerate() {
        let w = if i + 1 == recent.len() { 1.0 } else { 0.5 };
        for g in genres(s) {
            *gweight.entry(g).or_default() += w;
        }
    }
    gweight
}

fn rank(cands: Vec<(Song, Rel)>, recent: &[Song], queued: &HashSet<String>, bpms: &HashMap<String, f64>, rng: &mut impl Rng) -> Vec<Song> {
    let Some(seed) = recent.last() else { return Vec::new() };
    let gweight = station_genres(recent);
    let seed_bpm = bpms.get(&seed.id).copied();
    let years: Vec<i64> = recent.iter().filter_map(year).collect();
    let seed_year = (!years.is_empty()).then(|| years.iter().sum::<i64>() / years.len() as i64);
    let recent_artists: HashSet<String> = recent.iter().filter_map(|s| s.artist.as_ref().map(|a| a.to_lowercase())).collect();
    let total: f64 = gweight.values().sum::<f64>().max(1.0);

    let mut best: HashMap<String, (Song, f64)> = HashMap::new();
    for (song, rel) in cands {
        if queued.contains(&song.id) || recent.iter().any(|r| r.id == song.id) || song.duration.is_some_and(|d| d < 60.0) {
            continue;
        }
        let g = genres(&song);
        let shared: f64 = g.iter().filter_map(|x| gweight.get(x)).sum();
        let overlap = (shared / total).min(1.0);
        // Off-genre songs only via the closest relationships (and only when both are tagged).
        if !gweight.is_empty() && !g.is_empty() && shared == 0.0 && !matches!(rel, Rel::SameArtist | Rel::Similar | Rel::SimilarSong) {
            continue;
        }
        let tempo = match (seed_bpm, bpms.get(&song.id)) {
            (Some(a), Some(&b)) => {
                let r = (a / b).ln().abs();
                let d = r.min((r - 2f64.ln()).abs());
                (1.0 - d / 0.15).max(0.0)
            }
            _ => 0.5,
        };
        let era = match (seed_year, year(&song)) {
            (Some(a), Some(b)) => (1.0 - (a - b).abs() as f64 / 15.0).max(0.0),
            _ => 0.5,
        };
        let repeat = song.artist.as_ref().is_some_and(|a| recent_artists.contains(&a.to_lowercase()));
        let score = rel.weight() + 0.7 * overlap + 0.2 * tempo + 0.15 * era - if repeat { 0.25 } else { 0.0 } + rng.gen_range(0.0..0.35);
        let e = best.entry(song.id.clone()).or_insert((song, f64::MIN));
        e.1 = e.1.max(score);
    }
    let mut ranked: Vec<(Song, f64)> = best.into_values().collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());

    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let mut picked: Vec<Song> = Vec::new();
    for (song, _) in ranked {
        if picked.len() >= PICKS {
            break;
        }
        let n = per_artist.entry(song.artist.clone().unwrap_or_default().to_lowercase()).or_default();
        // Two per artist a batch: a station, not a few artists on rotation.
        if *n >= 2 {
            continue;
        }
        *n += 1;
        picked.push(song);
    }
    order_by_tempo(picked, seed_bpm, bpms)
}

/// Greedy chain: from the current tempo, take whichever of the next few picks is
/// closest in tempo (half/double time counts as close). Unknown tempos stay put.
fn order_by_tempo(mut rest: Vec<Song>, start: Option<f64>, bpms: &HashMap<String, f64>) -> Vec<Song> {
    let dist = |a: f64, b: f64| {
        let r = (a / b).ln().abs();
        r.min((r - 2f64.ln()).abs())
    };
    let mut out = Vec::with_capacity(rest.len());
    let mut cur = start;
    while !rest.is_empty() {
        let window = rest.len().min(4);
        let best = match cur {
            Some(c) => (0..window).min_by(|&i, &j| {
                let di = bpms.get(&rest[i].id).map_or(0.2, |&b| dist(c, b));
                let dj = bpms.get(&rest[j].id).map_or(0.2, |&b| dist(c, b));
                di.partial_cmp(&dj).unwrap()
            }),
            None => Some(0),
        }
        .unwrap_or(0);
        let s = rest.remove(best);
        if let Some(&b) = bpms.get(&s.id) {
            cur = Some(b);
        }
        out.push(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    fn song(id: &str) -> Song {
        serde_json::from_value(serde_json::json!({ "id": id, "title": id })).unwrap()
    }

    fn tagged(id: &str, artist: &str, genres: &[&str]) -> Song {
        let g: Vec<_> = genres.iter().map(|n| serde_json::json!({ "name": n })).collect();
        serde_json::from_value(serde_json::json!({ "id": id, "title": id, "artist": artist, "genres": g, "duration": 200.0 })).unwrap()
    }

    #[test]
    fn tempo_chain_prefers_close_tempos() {
        let bpms: HashMap<String, f64> = [("a", 140.0), ("b", 124.0), ("c", 87.0)].iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let out = order_by_tempo(vec![song("a"), song("b"), song("c")], Some(125.0), &bpms);
        let ids: Vec<&str> = out.iter().map(|s| s.id.as_str()).collect();
        // 124 first; then from 124, 140 (12 %) beats 87 (~-35 %, not near half/double).
        assert_eq!(ids, vec!["b", "a", "c"]);
    }

    #[test]
    fn genres_merge_list_and_tag() {
        let s: Song = serde_json::from_value(serde_json::json!({
            "id": "x", "title": "x", "genre": "Electronic; Trip Hop",
            "genres": [{ "name": "Electronic" }, { "name": "Art Pop" }]
        }))
        .unwrap();
        let g = genres(&s);
        assert!(g.contains("electronic") && g.contains("trip hop") && g.contains("art pop") && g.len() == 3);
    }

    #[test]
    fn off_genre_far_relations_are_dropped() {
        let recent = vec![tagged("seed", "Gorillaz", &["Trip Hop", "Alternative Rock"])];
        let cands = vec![
            (tagged("metal", "Slipknot", &["Nu Metal"]), Rel::TwoHops),
            (tagged("folk", "Vance Joy", &["Indie Folk"]), Rel::Genre),
            (tagged("trip", "Massive Attack", &["Trip Hop"]), Rel::TwoHops),
            (tagged("near", "Blur", &["Britpop"]), Rel::Similar),
        ];
        let mut rng = rand::rngs::StdRng::seed_from_u64(1);
        let ids: HashSet<String> = rank(cands, &recent, &HashSet::new(), &HashMap::new(), &mut rng).into_iter().map(|s| s.id).collect();
        assert!(ids.contains("trip") && ids.contains("near"));
        assert!(!ids.contains("metal") && !ids.contains("folk"));
    }
}
