//! Fetching from the server (or the local library for `la-` / `lr-` ids). Callbacks run on the
//! UI thread.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use serde_json::{json, Value};

use blackbird_core::commands as cmd;

use super::model::{is_local, tracks_of, T};
use crate::bridge::shell::{self, api, app};

type R<X> = Result<X, String>;

/// An album and its songs.
pub fn album(id: &str, done: impl FnOnce(R<(Value, Vec<T>)>) + 'static) {
    if is_local(id) {
        let core = app().core().clone();
        let id = id.to_string();
        shell::blocking(move || cmd::local_album(&core, id), move |r| {
            done(r.map(|v| {
                let songs = tracks_of(v.get("song"));
                (v, songs)
            }))
        });
        return;
    }
    api("getAlbum", json!({ "id": id }), move |r| {
        done(r.and_then(|v| {
            let a = v.get("album").cloned().ok_or("No such album")?;
            let songs = tracks_of(a.get("song"));
            Ok((a, songs))
        }))
    });
}

/// An artist (with its albums).
pub fn artist(id: &str, done: impl FnOnce(R<Value>) + 'static) {
    if is_local(id) {
        let core = app().core().clone();
        let id = id.to_string();
        shell::blocking(move || cmd::local_artist(&core, id), done);
        return;
    }
    api("getArtist", json!({ "id": id }), move |r| done(r.and_then(|v| v.get("artist").cloned().ok_or_else(|| "No such artist".to_string()))));
}

pub fn playlist(id: &str, done: impl FnOnce(R<(Value, Vec<T>)>) + 'static) {
    api("getPlaylist", json!({ "id": id }), move |r| {
        done(r.and_then(|v| {
            let p = v.get("playlist").cloned().ok_or("No such playlist")?;
            let songs = tracks_of(p.get("entry"));
            Ok((p, songs))
        }))
    });
}

/// Every album of these ids with its songs, in the order given.
pub fn albums(ids: Vec<String>, done: impl FnOnce(Vec<(Value, Vec<T>)>) + 'static) {
    if ids.iter().any(|i| is_local(i)) {
        let core = app().core().clone();
        shell::blocking(
            move || ids.into_iter().filter_map(|id| cmd::local_album(&core, id).ok()).collect::<Vec<Value>>(),
            move |vs| {
                done(vs.into_iter().map(|v| {
                    let s = tracks_of(v.get("song"));
                    (v, s)
                }).collect())
            },
        );
        return;
    }
    let calls = ids.into_iter().map(|id| ("getAlbum".to_string(), json!({ "id": id }))).collect();
    shell::api_all(calls, move |rs| {
        done(
            rs.into_iter()
                .filter_map(|r| r.ok())
                .filter_map(|v| v.get("album").cloned())
                .map(|a| {
                    let s = tracks_of(a.get("song"));
                    (a, s)
                })
                .collect(),
        )
    });
}

/// All of an artist's songs, oldest album first.
pub fn artist_songs(id: &str, done: impl FnOnce(R<Vec<T>>) + 'static) {
    artist(id, move |r| match r {
        Err(e) => done(Err(e)),
        Ok(a) => {
            let mut al: Vec<(u64, String)> = a
                .get("album")
                .and_then(Value::as_array)
                .map(|v| v.iter().filter_map(|x| Some((x.get("year").and_then(Value::as_u64).unwrap_or(0), x.get("id")?.as_str()?.to_string()))).collect())
                .unwrap_or_default();
            al.sort_by_key(|x| x.0);
            albums(al.into_iter().map(|x| x.1).collect(), move |v| done(Ok(v.into_iter().flat_map(|(_, s)| s).collect())));
        }
    });
}

// ---------------------------------------------------------------- the whole library's songs

struct AllSongs {
    songs: Rc<Vec<T>>,
    done: bool,
    at: Option<Instant>,
    loading: bool,
    waiting: Vec<Box<dyn FnOnce(Rc<Vec<T>>, bool)>>,
}

thread_local! {
    static ALL: RefCell<AllSongs> = RefCell::new(AllSongs { songs: Rc::new(Vec::new()), done: false, at: None, loading: false, waiting: Vec::new() });
}

/// Every song on the server (search3 in pages of 500), kept for ten minutes. `progress` is
/// called with what's in so far (and `true` when it's all in).
pub fn all_songs(progress: impl FnMut(Rc<Vec<T>>, bool) + 'static) {
    let progress = Rc::new(RefCell::new(progress));
    let fresh = ALL.with(|a| {
        let a = a.borrow();
        a.done && a.at.is_some_and(|t| t.elapsed().as_secs() < 600)
    });
    if fresh {
        let s = ALL.with(|a| a.borrow().songs.clone());
        (progress.borrow_mut())(s, true);
        return;
    }
    let p = progress.clone();
    let loading = ALL.with(|a| {
        let mut a = a.borrow_mut();
        a.waiting.push(Box::new(move |s, d| (p.borrow_mut())(s, d)));
        std::mem::replace(&mut a.loading, true)
    });
    // Show what's there from before while it reloads.
    let have = ALL.with(|a| a.borrow().songs.clone());
    if !have.is_empty() {
        (progress.borrow_mut())(have, false);
    }
    if loading {
        return;
    }
    page(0, Vec::new(), Instant::now());
}

fn page(off: usize, mut got: Vec<T>, shown: Instant) {
    const N: usize = 500;
    api("search3", json!({ "query": "", "songCount": N, "songOffset": off, "artistCount": 0, "albumCount": 0 }), move |r| {
        let items = match r {
            Ok(v) => tracks_of(v.pointer("/searchResult3/song")),
            Err(e) => {
                ALL.with(|a| {
                    let mut a = a.borrow_mut();
                    a.loading = false;
                    a.waiting.clear();
                });
                shell::toast(format!("Couldn't load songs: {e}"));
                return;
            }
        };
        let last = items.len() < N || off > 2_000_000;
        got.extend(items);
        // Publish the first page, then every second or so, and at the end.
        let publish = last || off == 0 || shown.elapsed().as_millis() > 1000;
        let shown = if publish { Instant::now() } else { shown };
        if publish {
            let songs = Rc::new(got.clone());
            let waiting: Vec<_> = ALL.with(|a| {
                let mut a = a.borrow_mut();
                if last {
                    a.songs = songs.clone();
                    a.done = true;
                    a.at = Some(Instant::now());
                    a.loading = false;
                    std::mem::take(&mut a.waiting)
                } else {
                    Vec::new()
                }
            });
            if last {
                for w in waiting {
                    w(songs.clone(), true);
                }
            } else {
                // Partial: the Songs page shows what's in so far.
                PARTIAL.with(|p| {
                    if let Some(f) = p.borrow().as_ref() {
                        f(songs.clone());
                    }
                });
            }
        }
        if !last {
            page(off + N, got, shown);
        }
    });
}

thread_local! {
    /// Who wants partial results while the songs load (the Songs page).
    static PARTIAL: RefCell<Option<Box<dyn Fn(Rc<Vec<T>>)>>> = RefCell::new(None);
}

pub fn on_partial(f: Option<Box<dyn Fn(Rc<Vec<T>>)>>) {
    PARTIAL.with(|p| *p.borrow_mut() = f);
}

/// The songs, if they're all loaded.
pub fn songs_cached() -> Option<Rc<Vec<T>>> {
    ALL.with(|a| {
        let a = a.borrow();
        a.done.then(|| a.songs.clone())
    })
}
