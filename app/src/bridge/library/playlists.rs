//! Server playlists (lib/playlists.ts): create, add, remove rows, rename, delete.
//! Local-only tracks can't go into them.

use serde_json::{json, Value};

use super::model::T;
use crate::bridge::shell::{api, refresh_playlists, toast};

fn server_ids(songs: &[T]) -> Vec<String> {
    songs.iter().filter(|s| !s.id.starts_with("lt-")).map(|s| s.id.to_string()).collect()
}

/// Create a playlist; `done` gets its id.
pub fn create(name: &str, songs: &[T], done: impl FnOnce(Option<String>) + 'static) {
    api("createPlaylist", json!({ "name": name, "songId": server_ids(songs) }), move |r| match r {
        Ok(v) => {
            let id = v.pointer("/playlist/id").and_then(Value::as_str).map(String::from);
            refresh_playlists(move || done(id));
        }
        Err(e) => toast(format!("Couldn't create the playlist: {e}")),
    });
}

pub fn add(id: &str, songs: &[T], done: impl FnOnce() + 'static) {
    api("updatePlaylist", json!({ "playlistId": id, "songIdToAdd": server_ids(songs) }), move |r| match r {
        Ok(_) => refresh_playlists(done),
        Err(e) => toast(format!("Couldn't add to the playlist: {e}")),
    });
}

pub fn remove_indices(id: &str, indices: &[usize], done: impl FnOnce() + 'static) {
    let ix: Vec<String> = indices.iter().map(|i| i.to_string()).collect();
    api("updatePlaylist", json!({ "playlistId": id, "songIndexToRemove": ix }), move |r| match r {
        Ok(_) => refresh_playlists(done),
        Err(e) => toast(format!("Couldn't change the playlist: {e}")),
    });
}

pub fn rename(id: &str, name: &str, done: impl FnOnce() + 'static) {
    api("updatePlaylist", json!({ "playlistId": id, "name": name }), move |r| match r {
        Ok(_) => refresh_playlists(done),
        Err(e) => toast(format!("Couldn't rename the playlist: {e}")),
    });
}

pub fn delete(id: &str, done: impl FnOnce() + 'static) {
    api("deletePlaylist", json!({ "id": id }), move |r| match r {
        Ok(_) => refresh_playlists(done),
        Err(e) => toast(format!("Couldn't delete the playlist: {e}")),
    });
}
