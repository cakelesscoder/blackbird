//! The right-click menu for songs, albums, artists, playlists and queue rows (ContextMenu.tsx).

use std::rc::Rc;

use serde_json::json;
use slint::ComponentHandle;

use blackbird_core::commands as cmd;
use blackbird_core::downloads::Target as DlTarget;

use super::model::{is_local, songs as to_songs, T};
use crate::bridge::shell::{self, api, app, item, kind, more, open_menu, sep, toast, MenuHandlers};
use crate::{MenuEntry, Nav};

#[derive(Clone, Default, Debug)]
pub struct AlbumRef {
    pub id: String,
    pub name: String,
    pub artist_id: String,
    pub starred: bool,
    pub cover: String,
}

/// What a menu is about: songs given directly, or fetched for an album / artist / playlist.
#[derive(Clone, Default)]
pub struct Target {
    pub songs: Vec<T>,
    pub album: Option<AlbumRef>,
    pub artist: Option<(String, String)>,
    pub playlist: Option<(String, String)>,
    /// Opened on queue rows (not the playing one): these positions.
    pub queue: Option<Vec<usize>>,
    /// The songs are rows of this playlist, at these positions.
    pub in_playlist: Option<(String, Vec<usize>)>,
}

/// Run `f` with the target's songs (fetching them first for albums, artists and playlists).
pub fn with_songs(t: &Target, f: impl FnOnce(Vec<T>) + 'static) {
    let go = move |s: Vec<T>| {
        if s.is_empty() {
            toast("Nothing to play here");
        } else {
            f(s)
        }
    };
    if !t.songs.is_empty() {
        go(t.songs.clone());
    } else if let Some(a) = &t.album {
        super::fetch::album(&a.id, move |r| match r {
            Ok((_, s)) => go(s),
            Err(e) => toast(e),
        });
    } else if let Some((id, _)) = &t.playlist {
        super::fetch::playlist(id, move |r| match r {
            Ok((_, s)) => go(s),
            Err(e) => toast(e),
        });
    } else if let Some((id, _)) = &t.artist {
        super::fetch::artist_songs(id, move |r| match r {
            Ok(s) => go(s),
            Err(e) => toast(e),
        });
    }
}

fn plural_tracks(s: &[T]) -> String {
    if s.len() > 1 {
        format!("{} tracks", s.len())
    } else {
        s.first().map(|x| format!("\"{}\"", x.title)).unwrap_or_default()
    }
}

/// Open the menu for `t` at window position (x, y).
pub fn open(x: f32, y: f32, t: Target) {
    let a = app();
    let (server, dj, downloaded, starred_over, ratings) = {
        let st = a.st.borrow();
        (st.server, st.dj, st.downloaded.clone(), st.starred.clone(), st.ratings.clone())
    };
    if server && a.st.borrow().playlists.is_empty() {
        shell::refresh_playlists(|| {});
    }
    let one = if t.songs.len() == 1 { Some(t.songs[0].clone()) } else { None };
    let what = t
        .album
        .as_ref()
        .map(|a| a.name.clone())
        .or(t.artist.as_ref().map(|a| a.1.clone()))
        .or(t.playlist.as_ref().map(|p| p.1.clone()))
        .unwrap_or_else(|| one.as_ref().map(|s| s.title.to_string()).unwrap_or_else(|| format!("{} tracks", t.songs.len())));
    let icon = if t.album.is_some() {
        "album"
    } else if t.artist.is_some() {
        "artist"
    } else if t.playlist.is_some() {
        "list"
    } else {
        ""
    };
    let all_downloaded = !t.songs.is_empty() && t.songs.iter().all(|s| downloaded.contains(&*s.id));
    let server_songs = match (&t.album, &t.artist) {
        (Some(a), _) => !is_local(&a.id),
        (_, Some(ar)) => !is_local(&ar.0),
        _ => t.playlist.is_some() || t.songs.iter().any(|s| !is_local(&s.id)),
    };
    // Whose songs "remove all by" would take out.
    let queue_songs: Vec<T> = (0..super::super::queue::len()).filter_map(super::super::queue::track_at).collect();
    let queue_at = super::super::player::with_pv(|p| p.index);
    let who: Option<(Option<String>, String)> = if let Some((id, name)) = &t.artist {
        Some(((!is_local(id)).then(|| id.clone()), name.clone()))
    } else if t.queue.is_some() && !t.songs.is_empty() && !t.songs[0].artist.is_empty() && t.songs.iter().all(|s| s.artist == t.songs[0].artist) {
        let same_id = t.songs.iter().all(|s| !s.artist_id.is_empty() && s.artist_id == t.songs[0].artist_id);
        Some((same_id.then(|| t.songs[0].artist_id.to_string()), t.songs[0].artist.to_string()))
    } else {
        None
    };
    let by_who = who
        .as_ref()
        .map(|(id, name)| {
            let lname = name.trim().to_lowercase();
            queue_songs
                .iter()
                .enumerate()
                .filter(|(i, s)| Some(*i) != queue_at && (id.as_deref().is_some_and(|id| &*s.artist_id == id) || s.artist.trim().to_lowercase() == lname))
                .count()
        })
        .unwrap_or(0);

    let mut e: Vec<MenuEntry> = Vec::new();
    if let Some(ix) = &t.queue {
        e.push(item("q-next", "Play next", "next"));
        e.push(item("q-end", "Move to end", "queue"));
        e.push(item("q-remove", format!("Remove from queue{}", if ix.len() > 1 { format!(" ({})", ix.len()) } else { String::new() }), "trash"));
        let min = if ix.iter().any(|&i| Some(i) == queue_at) { 0 } else { 1 };
        if let Some((_, name)) = &who {
            if by_who > min {
                e.push(item("remove-artist", format!("Remove all by {name} ({by_who})"), "artist"));
            }
        }
    } else {
        e.push(item("play", "Play", "play"));
        if one.is_none() || t.album.is_some() || t.artist.is_some() || t.playlist.is_some() {
            e.push(item("shuffle", "Shuffle", "shuffle"));
        }
        e.push(item("next", "Play next", "next"));
        e.push(item("end", "Add to end of queue", "queue"));
        e.push(item("mix-in", "Mix into queue", "shuffle"));
        if t.artist.is_some() && by_who > 0 {
            e.push(item("remove-artist", format!("Remove from queue ({by_who})"), "trash"));
        }
        if one.is_some() || t.artist.is_some() || t.album.is_some() {
            e.push(item("radio", if t.album.is_some() { "Album radio" } else if t.artist.is_some() { "Artist radio" } else { "Start radio" }, "mix"));
        }
    }
    if server && server_songs {
        e.push(more(item("add-pl", "Add to playlist", "list")));
    }
    if t.in_playlist.is_some() {
        e.push(item("pl-remove-rows", "Remove from this playlist", "trash"));
    }
    if dj && one.is_some() {
        e.push(sep());
        e.push(kind("deck-0", "Load to deck A", "deck-a"));
        e.push(kind("deck-1", "Load to deck B", "deck-b"));
    }
    e.push(sep());
    if server_songs && server {
        if t.album.is_some() || t.playlist.is_some() || t.artist.is_some() {
            e.push(item("download", "Download", "download"));
        } else if !all_downloaded {
            e.push(item("download", if t.songs.len() > 1 { format!("Download {}", t.songs.len()) } else { "Download".into() }, "download"));
        } else {
            e.push(item("undownload", "Remove download", "trash"));
        }
    }
    let starred_song = one.as_ref().map(|s| starred_over.get(&*s.id).copied().unwrap_or(s.starred)).unwrap_or(false);
    let mut rating = 0;
    if let Some(s) = &one {
        if server_songs && t.album.is_none() {
            rating = ratings.get(&*s.id).copied().unwrap_or(s.rating) as i32;
            e.push(kind("rating", "Rating", "rating"));
            e.push(item("fav", if starred_song { "Unfavourite" } else { "Favourite" }, if starred_song { "heart-fill" } else { "heart" }));
        }
    }
    if let Some(al) = &t.album {
        if !is_local(&al.id) {
            let st = starred_over.get(&al.id).copied().unwrap_or(al.starred);
            e.push(item("fav-album", if st { "Unfavourite album" } else { "Favourite album" }, if st { "heart-fill" } else { "heart" }));
        }
    }
    if let Some(s) = &one {
        if !s.album_id.is_empty() && t.album.is_none() {
            e.push(item("go-album", "Go to album", "album"));
        }
    }
    let artist_target = one.as_ref().map(|s| s.artist_id.to_string()).filter(|x| !x.is_empty()).or(t.album.as_ref().map(|a| a.artist_id.clone()).filter(|x| !x.is_empty()));
    if artist_target.is_some() && t.artist.is_none() {
        e.push(item("go-artist", "Go to artist", "artist"));
    }
    if one.is_some() || t.album.is_some() {
        e.push(item("spotify", "Open in Spotify", "share"));
    }
    if t.playlist.is_some() {
        e.push(sep());
        e.push(item("pl-rename", "Rename…", ""));
        e.push(shell::danger(item("pl-delete", "Delete playlist", "trash")));
    }

    let t = Rc::new(t);
    let on = {
        let t = t.clone();
        let one = one.clone();
        let who = who.clone();
        move |id: &str| act(id, &t, one.clone(), who.clone(), starred_song)
    };
    let rate = one.clone().map(|s| {
        Rc::new(move |n: i32| {
            super::rate(&s.id, n.clamp(0, 5) as u8);
        }) as Rc<dyn Fn(i32)>
    });
    let sub = {
        let t = t.clone();
        Rc::new(move |id: &str| -> Vec<MenuEntry> {
            if id != "add-pl" {
                return vec![];
            }
            let a = app();
            let st = a.st.borrow();
            let mut v = vec![item("pl-new", "New playlist…", "plus")];
            let skip: Vec<String> = t.playlist.iter().map(|p| p.0.clone()).chain(t.in_playlist.iter().map(|p| p.0.clone())).collect();
            let lists: Vec<_> = st.playlists.iter().filter(|(pid, _)| !skip.contains(pid)).collect();
            if !lists.is_empty() {
                v.push(sep());
            }
            for (pid, name) in lists {
                v.push(item(&format!("pl:{pid}"), name.as_str(), ""));
            }
            v
        }) as Rc<dyn Fn(&str) -> Vec<MenuEntry>>
    };
    open_menu(x, y, &what, icon, e, rating, MenuHandlers { on: Rc::new(on), rate, sub: Some(sub) });
}

fn go(route: &str, id: &str) {
    let ui = app().ui();
    ui.global::<crate::Ui>().set_fullscreen(false);
    ui.global::<Nav>().invoke_navigate_to(route.into(), id.into());
}

fn act(id: &str, t: &Rc<Target>, one: Option<T>, who: Option<(Option<String>, String)>, starred_song: bool) {
    let core = app().core().clone();
    match id {
        "q-next" => cmd::queue_move_many(&core, t.queue.clone().unwrap_or_default(), None),
        "q-end" => {
            let n = super::super::queue::len();
            cmd::queue_move_many(&core, t.queue.clone().unwrap_or_default(), Some(n));
        }
        "q-remove" => cmd::queue_remove_many(&core, t.queue.clone().unwrap_or_default()),
        "remove-artist" => {
            if let Some((aid, name)) = who {
                let n = cmd::queue_remove_artist(&core, aid, Some(name.clone()));
                toast(if n > 0 { format!("Removed {n} song{} by {name} from the queue", if n == 1 { "" } else { "s" }) } else { format!("Nothing by {name} left in the queue") });
            }
        }
        "play" => with_songs(t, move |s| cmd::play_queue(&core, to_songs(&s), 0, None)),
        "shuffle" => with_songs(t, |s| super::play_shuffled(s, None)),
        "next" => with_songs(t, move |s| cmd::queue_add(&core, to_songs(&s), true)),
        "end" => with_songs(t, move |s| cmd::queue_add(&core, to_songs(&s), false)),
        "mix-in" => with_songs(t, move |s| {
            if cmd::queue_scatter(&core, to_songs(&s)) == 0 {
                toast("Already in the queue");
            }
        }),
        "radio" => {
            let name = t.album.as_ref().map(|a| a.name.clone()).or(t.artist.as_ref().map(|a| a.1.clone()));
            let single = one.is_some() && t.album.is_none() && t.artist.is_none();
            with_songs(t, move |s| {
                let seeds = if single { vec![s[0].clone()] } else { s };
                let label = name.unwrap_or_else(|| format!("\"{}\"", seeds[0].title));
                super::start_radio(seeds);
                toast(format!("{label} radio: building a station of similar music"));
            });
        }
        "pl-new" => {
            let suggested = t.album.as_ref().map(|a| a.name.clone()).or(t.playlist.as_ref().map(|p| p.1.clone())).unwrap_or_default();
            let t = t.clone();
            shell::prompt_text("New playlist", &suggested, "Create", move |name| {
                let Some(name) = name else { return };
                with_songs(&t, move |s| {
                    let n = s.len();
                    let nm = name.clone();
                    super::playlists::create(&nm, &s, move |_| toast(format!("Created \"{name}\" with {n} track{}", if n == 1 { "" } else { "s" })));
                });
            });
        }
        x if x.starts_with("pl:") => {
            let pid = x[3..].to_string();
            let name = app().st.borrow().playlists.iter().find(|p| p.0 == pid).map(|p| p.1.clone()).unwrap_or_default();
            with_songs(t, move |s| {
                let what = plural_tracks(&s);
                super::playlists::add(&pid, &s, move || toast(format!("Added {what} to {name}")));
            });
        }
        "pl-remove-rows" => {
            if let Some((pid, ix)) = t.in_playlist.clone() {
                let n = ix.len();
                let pid2 = pid.clone();
                super::playlists::remove_indices(&pid, &ix, move || {
                    super::playlist_contents_changed(&pid2);
                    toast(format!("Removed {} from the playlist", if n > 1 { format!("{n} tracks") } else { "track".into() }));
                });
            }
        }
        "deck-0" | "deck-1" => {
            if let Some(s) = one {
                if let Err(e) = cmd::deck_load(&core, if id == "deck-0" { 0 } else { 1 }, s.to_song()) {
                    toast(e);
                }
            }
        }
        "download" => {
            let target = t
                .album
                .as_ref()
                .map(|a| DlTarget { kind: "album".into(), id: Some(a.id.clone()), name: a.name.clone(), cover_art: (!a.cover.is_empty()).then(|| a.cover.clone()) })
                .or(t.playlist.as_ref().map(|p| DlTarget { kind: "playlist".into(), id: Some(p.0.clone()), name: p.1.clone(), cover_art: None }));
            with_songs(t, move |s| {
                let mut target = target;
                if let Some(tg) = target.as_mut() {
                    if tg.cover_art.is_none() {
                        tg.cover_art = s.iter().find(|x| !x.cover.is_empty()).map(|x| x.cover.to_string());
                    }
                }
                let what = plural_tracks(&s);
                match cmd::download_songs(&core, core.app.clone(), to_songs(&s), None, target) {
                    Ok(()) => toast(format!("Downloading {what}")),
                    Err(e) => toast(e),
                }
            });
        }
        "undownload" => {
            for s in &t.songs {
                let _ = cmd::delete_download(&core, s.id.to_string());
            }
            shell::refresh_downloads();
        }
        "fav" => {
            if let Some(s) = one {
                let on = !starred_song;
                let sid = s.id.to_string();
                api(if on { "star" } else { "unstar" }, json!({ "id": sid }), move |r| match r {
                    Ok(_) => {
                        app().st.borrow_mut().starred.insert(sid, on);
                        toast(if on { "Added to favourites" } else { "Removed from favourites" });
                        super::favorites_changed();
                    }
                    Err(e) => toast(e),
                });
            }
        }
        "fav-album" => {
            if let Some(al) = t.album.clone() {
                let on = !app().st.borrow().starred.get(&al.id).copied().unwrap_or(al.starred);
                api(if on { "star" } else { "unstar" }, json!({ "albumId": al.id }), move |r| match r {
                    Ok(_) => {
                        app().st.borrow_mut().starred.insert(al.id.clone(), on);
                        toast(if on { "Album added to favourites" } else { "Album removed from favourites" });
                        super::favorites_changed();
                    }
                    Err(e) => toast(e),
                });
            }
        }
        "go-album" => {
            if let Some(s) = one {
                go("album", &s.album_id);
            }
        }
        "go-artist" => {
            let aid = one.as_ref().map(|s| s.artist_id.to_string()).filter(|x| !x.is_empty()).or(t.album.as_ref().map(|a| a.artist_id.clone()));
            if let Some(aid) = aid {
                go("artist", &aid);
            }
        }
        "spotify" => {
            let q = match &one {
                Some(s) => format!("{} {}", s.title, s.artist),
                None => t.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            };
            let url = format!("https://open.spotify.com/search/{}", urlencode(q.trim()));
            if let Err(e) = cmd::open_url(url) {
                toast(e);
            }
        }
        "pl-rename" => {
            if let Some((pid, name)) = t.playlist.clone() {
                let old = name.clone();
                shell::prompt_text("Rename playlist", &old, "Save", move |n| {
                    if let Some(n) = n.filter(|n| *n != name) {
                        let pid2 = pid.clone();
                        super::playlists::rename(&pid, &n, move || super::playlist_contents_changed(&pid2));
                    }
                });
            }
        }
        "pl-delete" => {
            if let Some((pid, name)) = t.playlist.clone() {
                shell::confirm(&format!("Delete the playlist \"{name}\"?"), "Delete", move || {
                    let pid2 = pid.clone();
                    super::playlists::delete(&pid, move || {
                        let ui = app().ui();
                        let nav = ui.global::<Nav>();
                        if nav.get_route() == "playlist" && nav.get_param() == pid2.as_str() {
                            nav.invoke_navigate("playlists".into());
                        }
                        toast("Playlist deleted");
                    });
                });
            }
        }
        _ => {}
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
