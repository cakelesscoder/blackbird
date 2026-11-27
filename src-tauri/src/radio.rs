//! Radio: when Auto DJ reaches the end of the queue, keep going with songs like
//! the one playing. Navidrome's similar songs (Last.fm-backed) first, then the
//! artist's top songs, then the same genre, then anything; for local music,
//! same artist / genre from the local library. The picks are ordered so tempos
//! change gradually, which gives the Auto DJ easier mixes.

use std::collections::{HashMap, HashSet};

use rand::seq::SliceRandom;
use serde_json::Value;

use crate::player::{Core, Song};

const PICKS: usize = 12;

fn songs(v: Option<&Value>) -> Vec<Song> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|s| serde_json::from_value::<Song>(s.clone()).ok()).collect())
        .unwrap_or_default()
}

fn s<'a>(song: &'a Song, k: &str) -> Option<&'a str> {
    song.extra.get(k).and_then(Value::as_str).filter(|x| !x.is_empty())
}

/// Candidate songs in order of preference (tiers), already shuffled within each tier.
async fn candidates(core: &Core, seed: &Song) -> Vec<Vec<Song>> {
    let mut tiers: Vec<Vec<Song>> = Vec::new();
    let local = seed.id.starts_with("lt-") || s(seed, "local").is_some() || seed.extra.get("local").and_then(Value::as_bool) == Some(true);
    let api = core.api.read().clone();
    match api.filter(|_| !local) {
        Some(api) => {
            let q = |pairs: &[(&str, String)]| pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>();
            // Same artist + similar artists' best-known songs: the core of the station.
            let mut core_tier = Vec::new();
            if let Some(artist) = &seed.artist {
                if let Ok(r) = api.get("getTopSongs", &q(&[("artist", artist.clone()), ("count", "10".into())])).await {
                    core_tier.extend(songs(r.pointer("/topSongs/song")));
                }
            }
            if let Some(aid) = s(seed, "artistId") {
                if let Ok(r) = api.get("getArtistInfo2", &q(&[("id", aid.to_string()), ("count", "8".into())])).await {
                    let names: Vec<String> = r
                        .pointer("/artistInfo2/similarArtist")
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|x| x["name"].as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    for name in names.into_iter().take(8) {
                        let mut got = match api.get("getTopSongs", &q(&[("artist", name.clone()), ("count", "6".into())])).await {
                            Ok(r) => songs(r.pointer("/topSongs/song")),
                            Err(_) => Vec::new(),
                        };
                        if got.is_empty() {
                            // No Last.fm top list: any of their songs in the library.
                            if let Ok(r) = api.get("search3", &q(&[("query", name.clone()), ("songCount", "15".into()), ("artistCount", "0".into()), ("albumCount", "0".into())])).await {
                                let lname = name.to_lowercase();
                                got = songs(r.pointer("/searchResult3/song")).into_iter().filter(|x| x.artist.as_deref().map(str::to_lowercase) == Some(lname.clone())).collect();
                            }
                        }
                        core_tier.extend(got);
                    }
                }
            }
            tiers.push(core_tier);
            if let Some(g) = s(seed, "genre") {
                if let Ok(r) = api.get("getRandomSongs", &q(&[("genre", g.to_string()), ("size", "30".into())])).await {
                    tiers.push(songs(r.pointer("/randomSongs/song")));
                }
            }
            if let Ok(r) = api.get("getSimilarSongs2", &q(&[("id", seed.id.clone()), ("count", "30".into())])).await {
                tiers.push(songs(r.pointer("/similarSongs2/song")));
            }
            if let Ok(r) = api.get("getRandomSongs", &q(&[("size", "30".into())])).await {
                tiers.push(songs(r.pointer("/randomSongs/song")));
            }
        }
        None => {
            let all = songs(Some(&core.local.tracks()));
            let artist = seed.artist.clone().unwrap_or_default().to_lowercase();
            let genre = s(seed, "genre").map(str::to_lowercase);
            let (mut same_artist, mut same_genre, mut rest) = (Vec::new(), Vec::new(), Vec::new());
            for t in all {
                if !artist.is_empty() && t.artist.as_deref().map(str::to_lowercase).as_deref() == Some(artist.as_str()) {
                    same_artist.push(t);
                } else if genre.is_some() && s(&t, "genre").map(str::to_lowercase) == genre {
                    same_genre.push(t);
                } else {
                    rest.push(t);
                }
            }
            rest.shuffle(&mut rand::thread_rng());
            rest.truncate(60);
            tiers.extend([same_artist, same_genre, rest]);
        }
    }
    let mut rng = rand::thread_rng();
    for t in tiers.iter_mut() {
        t.shuffle(&mut rng);
    }
    tiers
}

/// Pick the next stretch of radio: up to PICKS songs, at most two per artist,
/// skipping anything already queued, ordered for gentle tempo changes.
pub async fn pick(core: &Core, seed: &Song, queued: &HashSet<String>, bpms: &HashMap<String, f64>) -> Vec<Song> {
    let tiers = candidates(core, seed).await;
    let mut seen: HashSet<String> = queued.clone();
    seen.insert(seed.id.clone());
    let mut per_artist: HashMap<String, usize> = HashMap::new();
    let mut picked: Vec<Song> = Vec::new();
    // Take from the best tier first, but mix in a little of the next one for variety.
    for tier in tiers {
        for song in tier {
            if picked.len() >= PICKS {
                break;
            }
            if !seen.insert(song.id.clone()) || song.duration.is_some_and(|d| d < 60.0) {
                continue;
            }
            let a = song.artist.clone().unwrap_or_default().to_lowercase();
            let n = per_artist.entry(a).or_default();
            if *n >= 2 {
                continue;
            }
            *n += 1;
            picked.push(song);
        }
    }
    order_by_tempo(picked, bpms.get(&seed.id).copied(), bpms)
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

    fn song(id: &str) -> Song {
        serde_json::from_value(serde_json::json!({ "id": id, "title": id })).unwrap()
    }

    #[test]
    fn tempo_chain_prefers_close_tempos() {
        let bpms: HashMap<String, f64> = [("a", 140.0), ("b", 124.0), ("c", 87.0)].iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let out = order_by_tempo(vec![song("a"), song("b"), song("c")], Some(125.0), &bpms);
        let ids: Vec<&str> = out.iter().map(|s| s.id.as_str()).collect();
        // 124 first; then from 124, 140 (12 %) beats 87 (~-35 %, not near half/double).
        assert_eq!(ids, vec!["b", "a", "c"]);
    }
}
