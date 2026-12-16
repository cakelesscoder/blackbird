//! Smooth running order: arrange songs so each transition is easy to mix:
//! close in tempo (half / double time counts), harmonically compatible on the
//! Camelot wheel, and not the same artist twice in a row. A little randomness
//! keeps it from being the same set every time.

use std::collections::HashMap;

use rand::seq::SliceRandom;
use rand::Rng;

use crate::player::{Song, TrackInfoView};

/// Below this share of analysed songs, ordering wouldn't be meaningful.
pub const MIN_KNOWN: f64 = 0.5;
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

/// Two takes on one song this close together sound like a repeat.
const VERSION_GAP: usize = 8;
/// What putting two versions of a song back to back costs (more than any tempo or key clash).
const VERSION_COST: f64 = 40.0;

/// Words that mark a " - suffix" as naming a version rather than being part of the title.
const VERSION_WORDS: &[&str] = &[
    "live", "remaster", "remastered", "acoustic", "remix", "mix", "edit", "version", "demo", "mono", "stereo", "instrumental", "single", "radio", "extended",
    "deluxe", "bonus", "session", "sessions", "unplugged", "stripped", "cover", "take", "original", "explicit", "clean", "anniversary", "rerecorded",
    "recorded", "recording", "feat", "ft", "featuring", "with", "from", "rework", "reprise", "dub", "vip", "bootleg", "karaoke", "orchestral", "piano",
    "alternate", "alt", "outtake", "rehearsal", "soundtrack",
];

/// The song a track is a version of: its title without "(Live)", "[Demo]", "- 2011 Remaster",
/// "feat. X" and the like, so the studio cut, the live take and the remix all come out the
/// same. Numbered parts ("Pt. 2") stay distinct. Empty when there's no usable title.
pub fn work(title: &str) -> String {
    let t = title.to_lowercase();
    // Drop bracketed notes, except part numbers.
    let mut out = String::with_capacity(t.len());
    let mut note = String::new();
    let mut depth = 0usize;
    for c in t.chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                if depth == 1 {
                    note.clear();
                    continue;
                }
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let n = note.trim();
                    if n.starts_with("part ") || n.starts_with("pt ") || n.starts_with("pt.") {
                        out.push(' ');
                        out.push_str(n);
                    }
                    out.push(' ');
                    continue;
                }
            }
            _ => {}
        }
        if depth > 0 {
            note.push(c);
        } else {
            out.push(c);
        }
    }
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
            .map(|w| w.replace(['\'', '’'], ""))
            .filter(|w| !w.is_empty())
            .collect()
    };
    // "Title - Live at …": cut a dash suffix that names a version.
    let mut base = out.as_str();
    for sep in [" - ", " – ", " — ", " / "] {
        if let Some((head, tail)) = base.split_once(sep) {
            let tw = words(tail);
            let version = tw.iter().any(|w| VERSION_WORDS.contains(&w.as_str()) || (w.len() == 4 && w.chars().all(|c| c.is_ascii_digit())));
            if version && !words(head).is_empty() {
                base = head;
            }
        }
    }
    let mut w = words(base);
    // "Title feat. Someone"
    if let Some(i) = w.iter().position(|x| matches!(x.as_str(), "feat" | "ft" | "featuring")) {
        if i > 0 {
            w.truncate(i);
        }
    }
    if w.is_empty() {
        // Nothing but a bracket ("(Intro)"): go by everything in the title.
        w = words(&t);
    }
    w.join(" ")
}

/// Number each distinct song (versions share a number); 0 = no title to go by.
fn works<'a>(songs: impl Iterator<Item = &'a Song>) -> Vec<u32> {
    let mut ids: HashMap<String, u32> = HashMap::new();
    songs
        .map(|s| {
            let w = work(&s.title);
            if w.is_empty() {
                return 0;
            }
            let next = ids.len() as u32 + 1;
            *ids.entry(w).or_insert(next)
        })
        .collect()
}

/// Move versions of the same song apart: after ordering for tempo and key they tend to sit
/// together (same tempo, same key). `seq` holds indices into `work` / `feats`; `lead` is the
/// song playing before the list, if any. Each one that's too close to another version goes to
/// the spot where it mixes best among those far enough from all of them.
fn separate(seq: &mut Vec<usize>, work: &[u32], feats: &[Feat], lead: Option<(u32, Feat)>) {
    let n = seq.len();
    if n < 3 {
        return;
    }
    let mut count: HashMap<u32, usize> = HashMap::new();
    for &i in seq.iter() {
        if work[i] != 0 {
            *count.entry(work[i]).or_default() += 1;
        }
    }
    if let Some((w, _)) = lead {
        if let Some(c) = count.get_mut(&w) {
            *c += 1;
        }
    }
    if count.values().all(|c| *c < 2) {
        return;
    }
    // A short list with many versions can't keep them eight apart: ask for what fits.
    let gap_for = |w: u32| -> usize { (n / (count.get(&w).copied().unwrap_or(1) + 1)).clamp(1, VERSION_GAP) };
    let lead_w = lead.map_or(0, |l| l.0);
    // Distance from position `at` (were the song there) to the nearest version, `skip` being
    // the song's own current slot.
    let nearest = |seq: &[usize], w: u32, at: usize, skip: Option<usize>, reach: usize| -> usize {
        let mut best = usize::MAX;
        // Before: positions at-1, at-2, … (the lead counts as position -1).
        let mut d = 0;
        let mut q = at;
        while d < reach {
            if q == 0 {
                if lead_w == w {
                    best = best.min(d + 1);
                }
                break;
            }
            q -= 1;
            if Some(q) == skip {
                continue;
            }
            d += 1;
            if work[seq[q]] == w {
                best = best.min(d);
                break;
            }
        }
        // After: positions at, at+1, … (they shift up by one when the song goes in).
        let mut d = 0;
        let mut q = at;
        while d < reach && q < seq.len() {
            if Some(q) == skip {
                q += 1;
                continue;
            }
            d += 1;
            if work[seq[q]] == w {
                best = best.min(d);
                break;
            }
            q += 1;
        }
        best
    };
    let join = |a: Option<Feat>, b: Option<Feat>| match (a, b) {
        (Some(a), Some(b)) => cost(&a, &b, false),
        _ => 0.0,
    };
    let mut rng = rand::thread_rng();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
    let mut moves = 0;
    let mut i = 0;
    while i < n && moves < n * 2 && std::time::Instant::now() < deadline {
        let s = seq[i];
        let w = work[s];
        let gap = if w == 0 { 0 } else { gap_for(w) };
        // Only look back: the later of two close versions is the one that moves.
        let back = {
            let mut d = 0;
            let mut hit = false;
            let mut q = i;
            // (Exactly `gap` apart is far enough.)
            while d + 1 < gap {
                if q == 0 {
                    hit = lead_w == w;
                    break;
                }
                q -= 1;
                d += 1;
                if work[seq[q]] == w {
                    hit = true;
                    break;
                }
            }
            hit
        };
        if !back {
            i += 1;
            continue;
        }
        // Where could it go? Position p in the list without it.
        let at = |seq: &[usize], q: usize| -> Option<Feat> { seq.get(q).map(|&x| feats[x]) };
        let prev_of = |seq: &[usize], p: usize, skip: usize| -> Option<Feat> {
            // The song before insertion point p, ignoring the slot being moved.
            let mut q = p;
            loop {
                if q == 0 {
                    return lead.map(|l| l.1);
                }
                q -= 1;
                if q != skip {
                    return at(seq, q);
                }
            }
        };
        let next_of = |seq: &[usize], p: usize, skip: usize| -> Option<Feat> {
            let mut q = p;
            while q == skip {
                q += 1;
            }
            at(seq, q)
        };
        let mut best: Option<(f64, usize)> = None;
        let mut widest = (0usize, i);
        for p in 0..=n {
            if p == i || p == i + 1 {
                continue; // where it already is
            }
            let near = nearest(seq, w, p, Some(i), gap);
            if near < gap {
                if near != usize::MAX && near > widest.0 {
                    widest = (near, p);
                }
                continue;
            }
            let (a, b) = (prev_of(seq, p, i), next_of(seq, p, i));
            let c = join(a, Some(feats[s])) + join(Some(feats[s]), b) - join(a, b) + rng.gen::<f64>() * 1.5;
            if best.is_none_or(|(bc, _)| c < bc) {
                best = Some((c, p));
            }
        }
        // Nowhere far enough: take the furthest there is, if that beats where it sits.
        let here = nearest(seq, w, i, Some(i), gap);
        let to = match best {
            Some((_, p)) => Some(p),
            None if widest.0 > here => Some(widest.1),
            None => None,
        };
        match to {
            Some(p) => {
                let x = seq.remove(i);
                seq.insert(if p > i { p - 1 } else { p }, x);
                moves += 1;
                // Moved later: slot i holds a new song, look at it next. Moved earlier: the
                // songs up to i shifted along and are still fine.
                if p < i {
                    i += 1;
                }
            }
            None => i += 1,
        }
    }
}

/// Keep versions of the same song apart in a list that isn't being ordered for tempo and
/// key (a plain shuffle): same rule as the smooth order uses.
pub fn spread_versions(from: Option<&Song>, songs: Vec<Song>) -> Vec<Song> {
    let work = works(from.into_iter().chain(songs.iter()));
    let (lead, work) = match from {
        Some(_) => (Some((work[0], Feat { bpm: None, key: None })), work[1..].to_vec()),
        None => (None, work),
    };
    let feats = vec![Feat { bpm: None, key: None }; songs.len()];
    let mut seq: Vec<usize> = (0..songs.len()).collect();
    separate(&mut seq, &work, &feats, lead);
    let mut slots: Vec<Option<Song>> = songs.into_iter().map(Some).collect();
    seq.into_iter().map(|i| slots[i].take().unwrap()).collect()
}

/// Order `songs` for smooth mixing, starting after `from` (the song playing now).
/// Returns None when too few of them are analysed to do better than a shuffle.
pub fn order(from: Option<&Song>, songs: Vec<Song>, info: &HashMap<String, TrackInfoView>) -> Option<Vec<Song>> {
    order_with(from, songs, info, MIN_KNOWN)
}

/// `order` with a different share of songs that must be analysed (0 = any, as long as one is).
pub fn order_with(from: Option<&Song>, songs: Vec<Song>, info: &HashMap<String, TrackInfoView>, min_known: f64) -> Option<Vec<Song>> {
    let n = songs.len();
    if n < 3 {
        return None;
    }
    let known = songs.iter().filter(|s| info.get(&s.id).is_some_and(|i| i.bpm.is_some())).count();
    if known == 0 || (known as f64) < n as f64 * min_known {
        return None;
    }
    let mut rng = rand::thread_rng();
    let (mut good, mut rest): (Vec<Song>, Vec<Song>) = songs.into_iter().partition(|s| info.get(&s.id).is_some_and(|i| i.bpm.is_some()));
    good.shuffle(&mut rng);
    rest.shuffle(&mut rng);
    // Unanalysed songs go after the ordered ones; everything is indexed good-then-rest.
    let ng = good.len();
    let feats: Vec<Feat> = good.iter().chain(rest.iter()).map(|s| feat(info.get(&s.id))).collect();
    let arts: Vec<String> = good.iter().map(artist).collect();
    let all_work = works(from.into_iter().chain(good.iter()).chain(rest.iter()));
    let (lead_work, work) = match from {
        Some(_) => (all_work[0], &all_work[1..]),
        None => (0, &all_work[..]),
    };

    // Greedy walk from the current song (or a random start), with a little jitter.
    let mut left: Vec<usize> = (0..ng).collect();
    let mut path = Vec::with_capacity(ng);
    // The songs just placed: another version of one of them shouldn't follow soon.
    let mut recent: std::collections::VecDeque<u32> = std::collections::VecDeque::with_capacity(VERSION_GAP);
    if lead_work != 0 {
        recent.push_back(lead_work);
    }
    let (mut cur_f, mut cur_a) = match from {
        Some(s) => (feat(info.get(&s.id)), artist(s)),
        None => {
            let i = left.swap_remove(0);
            path.push(i);
            recent.push_back(work[i]);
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
            let mut c = cost(&cur_f, &feats[i], !cur_a.is_empty() && cur_a == arts[i]) + rng.gen::<f64>() * 1.5;
            if work[i] != 0 && recent.contains(&work[i]) {
                c += VERSION_COST;
            }
            if c < best.0 {
                best = (c, slot);
            }
        }
        let i = left.swap_remove(best.1);
        path.push(i);
        if recent.len() == VERSION_GAP {
            recent.pop_front();
        }
        recent.push_back(work[i]);
        cur_f = feats[i];
        cur_a = arts[i].clone();
    }

    // 2-opt: reverse stretches when that makes the joins cheaper (fixes the
    // leftovers greedy leaves for the end).
    let len = path.len();
    if len <= POLISH_MAX && len >= 4 {
        let start_f = from.map(|s| feat(info.get(&s.id)));
        let pc = |p: &[usize], i: usize, j: usize| {
            let (a, b) = (p[i], p[j]);
            let versions = work[a] != 0 && work[a] == work[b];
            cost(&feats[a], &feats[b], arts[a] == arts[b] && !arts[a].is_empty()) + if versions { VERSION_COST } else { 0.0 }
        };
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

    // Versions of one song share a tempo and a key, so the walk above tends to leave them a
    // few songs apart at best: spread them properly.
    path.extend(ng..ng + rest.len());
    separate(&mut path, work, &feats, from.map(|s| (lead_work, feat(info.get(&s.id)))));

    let mut slots: Vec<Option<Song>> = good.into_iter().chain(rest).map(Some).collect();
    Some(path.into_iter().map(|i| slots[i].take().unwrap()).collect())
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
    // Each new song gets its own stretch of the queue, in this order: with versions of a song
    // far apart here, they land far apart there.
    let new = spread_versions(None, new);
    let (m, n) = (upcoming.len(), new.len());
    if n == 0 {
        return upcoming;
    }
    if m == 0 {
        return order(None, new.clone(), info).unwrap_or_else(|| spread_versions(None, new));
    }
    // Which song each track is a version of, numbered across both lists.
    let all_work = works(upcoming.iter().chain(new.iter()));
    let (up_work, new_work) = all_work.split_at(m);
    // Gaps where a version of the same song is close by: among what's queued, and among the
    // new songs already given a place.
    let mut placed_work: Vec<(usize, u32)> = Vec::new();
    let crowded = |g: usize, w: u32, placed_work: &[(usize, u32)]| -> bool {
        w != 0
            && (up_work[g.saturating_sub(VERSION_GAP)..(g + VERSION_GAP).min(m)].contains(&w)
                || placed_work.iter().any(|(pg, pw)| *pw == w && pg.abs_diff(g) < VERSION_GAP))
    };
    let f = |s: &Song| feat(info.get(&s.id));
    let known = |x: &Feat| x.bpm.is_some();
    // Gap g = just before upcoming[g]; gap m = the end. Gap 0 would displace the cued track.
    let mut placed: Vec<(usize, Song)> = Vec::with_capacity(n);
    for (k, s) in new.into_iter().enumerate() {
        let lo = 1 + k * m / n;
        // (Stretches don't share a gap, so two new songs never land back to back.)
        let hi = ((k + 1) * m / n).clamp(lo.min(m), m);
        let sf = f(&s);
        let sw = new_work[k];
        let mut best = (f64::MAX, lo.min(m));
        let mut clear = false;
        for g in lo.min(m)..=hi {
            clear |= !crowded(g, sw, &placed_work);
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
            } + if crowded(g, sw, &placed_work) { VERSION_COST } else { 0.0 };
            if c < best.0 {
                best = (c, g);
            }
        }
        if !clear {
            // A version of it sits right by every spot in its stretch: take the nearest
            // spot outside that's clear of them.
            let near = (1..=VERSION_GAP * 2).flat_map(|d| [hi + d, lo.saturating_sub(d)]).find(|g| (1..=m).contains(g) && !crowded(*g, sw, &placed_work));
            if let Some(g) = near {
                best.1 = g;
            }
        }
        placed_work.push((best.1, sw));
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

    fn titled(id: &str, title: &str) -> Song {
        serde_json::from_value(serde_json::json!({ "id": id, "title": title, "artist": "a" })).unwrap()
    }

    #[test]
    fn versions_are_recognised_as_one_song() {
        for t in [
            "Youngblood",
            "Youngblood (Live)",
            "Youngblood - Live from Meet You There Tour",
            "Youngblood [Acoustic]",
            "Youngblood - R3HAB Remix",
            "Youngblood (feat. Someone)",
            "Youngblood feat. Someone",
            "Youngblood - 2011 Remaster",
            "Youngblood - Remastered 2009",
            "YOUNGBLOOD (Demo) [Explicit]",
        ] {
            assert_eq!(work(t), "youngblood", "{t}");
        }
        // Different songs stay different.
        assert_ne!(work("Bleed It Out"), work("Bleed"));
        assert_ne!(work("Song (Part 1)"), work("Song (Part 2)"));
        assert_ne!(work("Song, Pt. 1"), work("Song, Pt. 2"));
        assert_ne!(work("Symphony No. 5 - Allegro"), work("Symphony No. 5 - Andante"));
        assert_eq!(work("Don't Stop"), work("Don’t Stop (Live)"));
        assert_eq!(work("Change (In the House of Flies)"), work("Change (In the House of Flies) - Acoustic"));
        // A title that is only a bracket still gets a name; no title gets none.
        assert_eq!(work("(Intro)"), "intro");
        assert_eq!(work(""), "");
    }

    /// Smallest distance between two versions of one song in a list.
    fn closest_versions(v: &[Song]) -> usize {
        let w: Vec<String> = v.iter().map(|s| work(&s.title)).collect();
        let mut best = usize::MAX;
        for i in 0..w.len() {
            for j in i + 1..w.len() {
                if w[i] == w[j] {
                    best = best.min(j - i);
                }
            }
        }
        best
    }

    #[test]
    fn versions_of_a_song_are_kept_apart() {
        // 60 songs: 12 of them come in three versions sharing a tempo and a key (so the
        // smooth order wants them side by side), the rest are singles.
        let mut info = HashMap::new();
        let mut songs = Vec::new();
        for i in 0..12 {
            for (v, tag) in ["", " (Live)", " - Acoustic"].iter().enumerate() {
                let id = format!("v{i}_{v}");
                info.insert(id.clone(), TrackInfoView { bpm: Some(100.0 + 5.0 * i as f64), key: Some(((i % 12) as u8, false)) });
                songs.push(titled(&id, &format!("Song {i}{tag}")));
            }
        }
        for i in 0..24 {
            let id = format!("o{i}");
            info.insert(id.clone(), TrackInfoView { bpm: Some(98.0 + 2.5 * i as f64), key: Some(((i * 5 % 12) as u8, i % 2 == 0)) });
            songs.push(titled(&id, &format!("Other {i}")));
        }
        for _ in 0..20 {
            let out = order(None, songs.clone(), &info).unwrap();
            assert_eq!(out.len(), songs.len());
            assert!(closest_versions(&out) >= VERSION_GAP, "{:?}", out.iter().map(|s| &s.title).collect::<Vec<_>>());
            // Still a smooth order, not a shuffle.
            let step: f64 = out.windows(2).map(|w| tempo_gap(info[&w[0].id].bpm.unwrap(), info[&w[1].id].bpm.unwrap())).sum::<f64>() / 59.0;
            assert!(step < 9.0, "average tempo step {step}");
        }
        // After the song that's playing, too.
        let from = titled("now", "Song 3 (Demo)");
        info.insert("now".into(), TrackInfoView { bpm: Some(115.0), key: Some((3, false)) });
        for _ in 0..20 {
            let out = order(Some(&from), songs.clone(), &info).unwrap();
            let first = out.iter().position(|s| work(&s.title) == "song 3").unwrap();
            assert!(first + 1 >= VERSION_GAP, "a version of the playing song came up {first} songs later");
        }
        // Nothing analysed: a plain shuffle gets the same treatment.
        for _ in 0..20 {
            let mut plain = songs.clone();
            plain.shuffle(&mut rand::thread_rng());
            let out = spread_versions(None, plain);
            assert_eq!(out.len(), songs.len());
            assert!(closest_versions(&out) >= VERSION_GAP);
        }
        // A short list of nothing but versions can't keep them far apart: it's left whole.
        let few: Vec<Song> = (0..4).map(|i| titled(&format!("f{i}"), &format!("Same (take {i})"))).collect();
        assert_eq!(spread_versions(None, few).len(), 4);
    }

    #[test]
    fn scatter_keeps_versions_apart() {
        let info = HashMap::new();
        // Every tenth queued song is "Hit"; the new songs are versions of it.
        let upcoming: Vec<Song> = (0..80).map(|i| titled(&format!("q{i}"), &if i % 20 == 10 { "Hit".to_string() } else { format!("Q {i}") })).collect();
        let new: Vec<Song> = (0..4).map(|i| titled(&format!("n{i}"), &format!("Hit (Live {i})"))).collect();
        for _ in 0..20 {
            let out = scatter(upcoming.clone(), new.clone(), &info);
            assert_eq!(out.len(), 84);
            assert!(closest_versions(&out) >= VERSION_GAP, "{:?}", out.iter().map(|s| &s.title).collect::<Vec<_>>());
        }
        // An artist with three takes of everything, mixed into a long queue that already
        // has some of those songs: the stretches are narrow (3-4 songs each).
        let upcoming: Vec<Song> = (0..500).map(|i| titled(&format!("q{i}"), &if i % 50 == 25 { format!("Tune {}", i / 50) } else { format!("Q {i}") })).collect();
        let new: Vec<Song> = (0..47).flat_map(|i| ["", " (Live)", " (Remix)"].iter().enumerate().map(move |(v, t)| titled(&format!("n{i}_{v}"), &format!("Tune {i}{t}")))).collect();
        for _ in 0..10 {
            let out = scatter(upcoming.clone(), new.clone(), &info);
            assert_eq!(out.len(), 641);
            assert!(closest_versions(&out) >= VERSION_GAP, "closest {}", closest_versions(&out));
        }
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
