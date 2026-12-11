//! Music files on this PC, from the chosen folder (the Windows Music folder by default).
use crate::innertube::hex;
use crate::models::{AlbumRef, ArtistRef, Song};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::tag::Accessor;
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const TYPES: [(&str, &str); 7] = [
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("opus", "audio/ogg"),
    ("wav", "audio/wav"),
];

pub fn mime_of(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    TYPES.iter().find(|t| t.0 == ext).map(|t| t.1)
}

#[derive(Default)]
pub struct Local {
    files: Mutex<HashMap<String, PathBuf>>,
}

impl Local {
    pub fn path(&self, key: &str) -> Option<PathBuf> {
        self.files.lock().unwrap().get(key).cloned()
    }

    pub fn scan(&self, folder: &Path) -> Vec<Song> {
        let mut files = HashMap::new();
        let mut songs: Vec<Song> = walkdir::WalkDir::new(folder)
            .max_depth(8)
            .into_iter()
            .flatten()
            .filter(|e| e.file_type().is_file() && mime_of(e.path()).is_some())
            .take(10_000)
            .map(|e| {
                let path = e.path();
                let key = hex(&Sha1::digest(path.to_string_lossy().as_bytes()))[..16].to_string();
                files.insert(key.clone(), path.to_path_buf());
                read(path, &key)
            })
            .collect();
        songs.sort_by_key(|s| s.title.to_lowercase());
        *self.files.lock().unwrap() = files;
        songs
    }

    pub fn art(&self, key: &str) -> Option<(Vec<u8>, String)> {
        let file = lofty::read_from_path(self.path(key)?).ok()?;
        let picture = file.primary_tag().or_else(|| file.first_tag())?.pictures().first()?;
        let mime = picture.mime_type().map_or_else(|| "image/jpeg".to_string(), |m| m.to_string());
        Some((picture.data().to_vec(), mime))
    }
}

fn read(path: &Path, key: &str) -> Song {
    let mut song = Song {
        id: format!("local:{key}"),
        title: path.file_stem().and_then(|s| s.to_str()).unwrap_or("Unknown").to_string(),
        ..Song::default()
    };
    let Ok(file) = lofty::read_from_path(path) else { return song };
    song.duration_sec = file.properties().duration().as_secs() as u32;
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        if let Some(t) = tag.title().filter(|t| !t.trim().is_empty()) {
            song.title = t.to_string();
        }
        if let Some(a) = tag.artist() {
            song.artists = vec![ArtistRef { name: a.to_string(), id: None }];
        }
        song.album = tag.album().map(|a| AlbumRef { title: a.to_string(), id: None });
        if !tag.pictures().is_empty() {
            song.thumbnail = Some(format!("art:{key}"));
        }
    }
    song
}
