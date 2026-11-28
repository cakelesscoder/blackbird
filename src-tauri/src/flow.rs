//! Smooth running order: arrange songs so each transition is easy to mix:
//! close in tempo (half / double time counts), harmonically compatible on the
//! Camelot wheel, and not the same artist twice in a row. A little randomness
//! keeps it from being the same set every time.

use std::collections::HashMap;

use rand::seq::SliceRandom;
use rand::Rng;

use crate::player::{Song, TrackInfoView};

/// Below this share of analysed songs, ordering wouldn't be meaningful.
const MIN_KNOWN: f64 = 0.5;
/// Past this many songs, each step only looks at a random sample of what's left.
const SAMPLE: usize = 600;
/// 2-opt clean-up runs on lists up to this long.
const POLISH_MAX: usize = 600;

#[derive(Clone, Copy)]
struct Feat {
    bpm: Option<f64>,
    /// Camelot (number 1..=12, minor)
    key: Option<(u8, bool)>,
}

fn camelot(tonic: u8, minor: bool) -> u8 {
    let p = if minor { (tonic + 3) % 12 } else { tonic } as u32;
    (((7 * p) % 12 + 7) % 12 + 1) as u8
}

fn feat(info: Option<&TrackInfoView>) -> Feat {
    Feat {
        bpm: info.and_then(|i| i.bpm).filter(|b| *b > 30.0),
        key: info.and_then(|i| i.key).map(|(t, m)| (camelot(t, m), m)),
    }
}

/// Tempo gap in percent, allowing half / double time.
fn tempo_gap(a: f64, b: f64) -> f64 {
    let r = crate::audio::engine::octave_ratio(a, b);
    r.ln().abs() * 100.0
}

fn key_cost(a: (u8, bool), b: (u8, bool)) -> f64 {
    let d = (a.0 as i32 - b.0 as i32).rem_euclid(12);
    let step = d.min(12 - d);
    match (step, a.1 == b.1) {
        (0, true) => 0.0,
        (1, true) | (0, false) => 1.0,
        (2, true) => 3.0, // energy boost: usable
        (1, false) => 4.0,
        _ => 7.0,
    }
}

/// How awkward the transition a -> b is (0 = perfect).
fn cost(a: &Feat, b: &Feat, same_artist: bool) -> f64 {
    let t = match (a.bpm, b.bpm) {
        (Some(x), Some(y)) => {
            let g = tempo_gap(x, y);
            // A few percent is invisible after a ramp; big jumps get expensive fast.
            g * 0.6 + (g - 6.0).max(0.0) * 1.5
        }
        _ => 5.0,
    };
    let k = match (a.key, b.key) {
        (Some(x), Some(y)) => key_cost(x, y),
        _ => 2.5,
    };
    t + k + if same_artist { 6.0 } else { 0.0 }
}

fn artist(s: &Song) -> String {
    s.artist.as_deref().unwrap_or("").to_lowercase()
}

/// Order `songs` for smooth mixing, starting after `from` (the song playing now).
/// Returns None when too few of them are analysed to do better than a shuffle.
pub fn order(from: Option<&Song>, songs: Vec<Song>, info: &HashMap<String, TrackInfoView>) -> Option<Vec<Song>> {
    let n = songs.len();
    if n < 3 {
        return None;
    }
    let known = songs.iter().filter(|s| info.get(&s.id).is_some_and(|i| i.bpm.is_some())).count();
    if (known as f64) < n as f64 * MIN_KNOWN {
        return None;
    }
    let mut rng = rand::thread_rng();
    let (mut good, mut rest): (Vec<Song>, Vec<Song>) = songs.into_iter().partition(|s| info.get(&s.id).is_some_and(|i| i.bpm.is_some()));
    good.shuffle(&mut rng);
    rest.shuffle(&mut rng);
    let feats: Vec<Feat> = good.iter().map(|s| feat(info.get(&s.id))).collect();
    let arts: Vec<String> = good.iter().map(artist).collect();

    // Greedy walk from the current song (or a random start), with a little jitter.
    let mut left: Vec<usize> = (0..good.len()).collect();
    let mut path = Vec::with_capacity(good.len());
    let (mut cur_f, mut cur_a) = match from {
        Some(s) => (feat(info.get(&s.id)), artist(s)),
        None => {
            let i = left.swap_remove(0);
            path.push(i);
            (feats[i], arts[i].clone())
        }
    };
    while !left.is_empty() {
        let pool = left.len();
        let look = pool.min(SAMPLE);
        let mut best = (f64::MAX, 0usize);
        // Candidates: everything, or a random sample of a long list.
        let cands: Vec<usize> = if pool > SAMPLE { (0..look).map(|_| rng.gen_range(0..pool)).collect() } else { (0..pool).collect() };
        for slot in cands {
            let i = left[slot];
            let c = cost(&cur_f, &feats[i], !cur_a.is_empty() && cur_a == arts[i]) + rng.gen::<f64>() * 1.5;
            if c < best.0 {
                best = (c, slot);
            }
        }
        let i = left.swap_remove(best.1);
        path.push(i);
        cur_f = feats[i];
        cur_a = arts[i].clone();
    }

    // 2-opt: reverse stretches when that makes the joins cheaper (fixes the
    // leftovers greedy leaves for the end).
    let len = path.len();
    if len <= POLISH_MAX && len >= 4 {
        let start_f = from.map(|s| feat(info.get(&s.id)));
        let pc = |p: &[usize], i: usize, j: usize| cost(&feats[p[i]], &feats[p[j]], arts[p[i]] == arts[p[j]] && !arts[p[i]].is_empty());
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(150);
        let mut improved = true;
        while improved && std::time::Instant::now() < deadline {
            improved = false;
            for i in 0..len - 1 {
                for j in i + 1..len {
                    // Reverse path[i..=j]. Edges before i and after j change.
                    let before_old = if i == 0 { start_f.map(|f| cost(&f, &feats[path[i]], false)) } else { Some(pc(&path, i - 1, i)) };
                    let before_new = if i == 0 { start_f.map(|f| cost(&f, &feats[path[j]], false)) } else { Some(pc(&path, i - 1, j)) };
                    let after_old = (j + 1 < len).then(|| pc(&path, j, j + 1));
                    let after_new = (j + 1 < len).then(|| pc(&path, i, j + 1));
                    let old = before_old.unwrap_or(0.0) + after_old.unwrap_or(0.0);
                    let new = before_new.unwrap_or(0.0) + after_new.unwrap_or(0.0);
                    if new + 1e-9 < old {
                        path[i..=j].reverse();
                        improved = true;
                    }
                }
            }
        }
    }

    let mut slots: Vec<Option<Song>> = good.into_iter().map(Some).collect();
    let mut out: Vec<Song> = path.into_iter().map(|i| slots[i].take().unwrap()).collect();
    out.extend(rest);
    Some(out)
}

/// Spread `new` songs through `upcoming` (what's queued after the playing track): one in
/// each stretch of the queue, so they come up evenly rather than in a block, and, where the
/// songs are analysed, at the spot in its stretch where it mixes best with its neighbours.
/// The very next song (already cued on the other deck) keeps its place.
pub fn scatter(upcoming: Vec<Song>, new: Vec<Song>, info: &HashMap<String, TrackInfoView>) -> Vec<Song> {
    let mut rng = rand::thread_rng();
    let have: std::collections::HashSet<&str> = upcoming.iter().map(|s| s.id.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    let mut new: Vec<Song> = new.into_iter().filter(|s| !have.contains(s.id.as_str()) && seen.insert(s.id.clone())).collect();
    new.shuffle(&mut rng);
    let (m, n) = (upcoming.len(), new.len());
    if n == 0 {
        return upcoming;
    }
    if m == 0 {
        return order(None, new.clone(), info).unwrap_or(new);
    }
    let f = |s: &Song| feat(info.get(&s.id));
    let known = |x: &Feat| x.bpm.is_some();
    // Gap g = just before upcoming[g]; gap m = the end. Gap 0 would displace the cued track.
    let mut placed: Vec<(usize, Song)> = Vec::with_capacity(n);
    for (k, s) in new.into_iter().enumerate() {
        let lo = 1 + k * m / n;
        // (Stretches don't share a gap, so two new songs never land back to back.)
        let hi = ((k + 1) * m / n).clamp(lo.min(m), m);
        let sf = f(&s);
        let mut best = (f64::MAX, lo.min(m));
        for g in lo.min(m)..=hi {
            let before = f(&upcoming[g - 1]);
            let after = upcoming.get(g).map(f);
            let c = if known(&sf) && known(&before) {
                let sa = artist(&s);
                let join = |x: &Feat, y: &Feat, same: bool| cost(x, y, same);
                let mut c = join(&before, &sf, !sa.is_empty() && sa == artist(&upcoming[g - 1]));
                if let Some(a) = after.filter(known) {
                    c += join(&sf, &a, !sa.is_empty() && sa == artist(&upcoming[g])) - join(&before, &a, false);
                }
                c + rng.gen::<f64>() * 1.5
            } else {
                rng.gen::<f64>() * 10.0
            };
            if c < best.0 {
                best = (c, g);
            }
        }
        placed.push((best.1, s));
    }
    placed.sort_by_key(|(g, _)| *g);
    let mut out = Vec::with_capacity(m + n);
    let mut placed = placed.into_iter().peekable();
    for (g, s) in upcoming.into_iter().enumerate() {
        while placed.peek().is_some_and(|(pg, _)| *pg <= g) {
            out.push(placed.next().unwrap().1);
        }
        out.push(s);
    }
    out.extend(placed.map(|(_, s)| s));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, artist: &str) -> Song {
        serde_json::from_value(serde_json::json!({ "id": id, "title": id, "artist": artist })).unwrap()
    }

    #[test]
    fn orders_for_smooth_tempo_and_keys() {
        let mut info = HashMap::new();
        let mut songs = Vec::new();
        // Tempos scattered 90..170 with keys round the wheel.
        let bpms = [128.0, 92.0, 170.0, 124.0, 100.0, 140.0, 126.0, 95.0, 160.0, 132.0, 110.0, 150.0];
        for (i, b) in bpms.iter().enumerate() {
            let id = format!("s{i}");
            info.insert(id.clone(), TrackInfoView { bpm: Some(*b), key: Some(((i * 7 % 12) as u8, i % 2 == 0)) });
            songs.push(song(&id, &format!("a{i}")));
        }
        let total = |v: &[Song]| -> f64 {
            v.windows(2).map(|w| cost(&feat(info.get(&w[0].id)), &feat(info.get(&w[1].id)), false)).sum()
        };
        let random = total(&songs);
        let ordered = order(None, songs.clone(), &info).unwrap();
        assert_eq!(ordered.len(), songs.len());
        assert!(total(&ordered) < random * 0.6, "{} vs {}", total(&ordered), random);
    }

    #[test]
    fn scatter_spreads_new_songs_through_the_queue() {
        let info = HashMap::new();
        let upcoming: Vec<Song> = (0..20).map(|i| song(&format!("q{i}"), "x")).collect();
        let new: Vec<Song> = (0..5).map(|i| song(&format!("n{i}"), "y")).chain([song("q3", "x")]).collect();
        let out = scatter(upcoming.clone(), new, &info);
        assert_eq!(out.len(), 25, "the duplicate of q3 isn't added again");
        assert_eq!(out[0].id, "q0", "the cued track stays next");
        // The queue's own order is untouched...
        let kept: Vec<&str> = out.iter().filter(|s| s.id.starts_with('q')).map(|s| s.id.as_str()).collect();
        assert_eq!(kept, upcoming.iter().map(|s| s.id.as_str()).collect::<Vec<_>>());
        // ...and the new ones are spread out: one in each fifth of it.
        let at: Vec<usize> = out.iter().enumerate().filter(|(_, s)| s.id.starts_with('n')).map(|(i, _)| i).collect();
        assert!(at.windows(2).all(|w| w[1] - w[0] >= 2), "{at:?}");
        assert!(at[0] <= 5 && *at.last().unwrap() >= 19, "{at:?}");
        // Nothing queued yet: they just become the queue.
        assert_eq!(scatter(Vec::new(), vec![song("a", "y"), song("b", "y")], &info).len(), 2);
    }

    #[test]
    fn unanalysed_go_last_and_too_few_means_none() {
        let mut info = HashMap::new();
        let songs: Vec<Song> = (0..6).map(|i| song(&format!("s{i}"), "x")).collect();
        for i in 0..4 {
            info.insert(format!("s{i}"), TrackInfoView { bpm: Some(120.0 + i as f64), key: None });
        }
        let o = order(None, songs.clone(), &info).unwrap();
        assert!(o[4..].iter().all(|s| s.id == "s4" || s.id == "s5"));
        let few: HashMap<String, TrackInfoView> = info.into_iter().take(1).collect();
        assert!(order(None, songs, &few).is_none());
    }
}
