//! Offline songs: fetched in the same 1 MB pieces as playback (reusing what's already cached), cover included.
use crate::models::Song;
use crate::store::{now_ms, Download, Store};
use crate::stream::{Streams, CHUNK};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

pub struct Downloads {
    store: Arc<Store>,
    streams: Arc<Streams>,
    http: reqwest::Client,
    pub dir: PathBuf,
    slots: Semaphore,
    /// Percent done of the ones being fetched; a song leaves this map when cancelled.
    progress: Mutex<HashMap<String, u8>>,
    changed: Box<dyn Fn() + Send + Sync>,
    runtime: tokio::runtime::Handle,
}

impl Downloads {
    pub fn new(runtime: tokio::runtime::Handle, store: Arc<Store>, streams: Arc<Streams>, http: reqwest::Client, changed: Box<dyn Fn() + Send + Sync>) -> Arc<Downloads> {
        let dir = store.dir.join("downloads");
        let _ = std::fs::create_dir_all(&dir);
        Arc::new(Downloads { store, streams, http, dir, slots: Semaphore::new(2), progress: Default::default(), changed, runtime })
    }

    pub fn progress(&self) -> HashMap<String, u8> {
        self.progress.lock().unwrap().clone()
    }

    /// The saved file of a downloaded song.
    pub fn file(&self, id: &str) -> Option<PathBuf> {
        let name = self.store.data().downloads.get(id).filter(|d| d.done).map(|d| d.file.clone())?;
        Some(self.dir.join(name)).filter(|p| p.exists())
    }

    /// Picks up what was still downloading when the app last closed.
    pub fn resume(self: &Arc<Self>) {
        let waiting: Vec<String> = self.store.data().downloads.values().filter(|d| !d.done && !d.failed).map(|d| d.song.id.clone()).collect();
        for id in waiting {
            self.start(id);
        }
    }

    /// Songs already saved or on their way are never fetched twice.
    pub fn add(self: &Arc<Self>, songs: Vec<Song>) {
        let start: Vec<String> = self.store.update(|d| {
            let mut start = Vec::new();
            for song in songs {
                if song.id.starts_with("local:") || d.downloads.get(&song.id).is_some_and(|x| !x.failed) {
                    continue;
                }
                start.push(song.id.clone());
                d.downloads.insert(song.id.clone(), Download { song, done: false, failed: false, file: String::new(), bytes: 0, added_at: now_ms() });
            }
            start
        });
        for id in start {
            self.start(id);
        }
        (self.changed)();
    }

    pub fn remove(&self, ids: &[String]) {
        let files: Vec<String> = self.store.update(|d| ids.iter().filter_map(|id| d.downloads.remove(id)).map(|x| x.file).collect());
        for id in ids {
            self.progress.lock().unwrap().remove(id);
            let _ = std::fs::remove_file(self.dir.join(format!("{id}.jpg")));
        }
        for f in files.iter().filter(|f| !f.is_empty()) {
            let _ = std::fs::remove_file(self.dir.join(f));
        }
        (self.changed)();
    }

    fn start(self: &Arc<Self>, id: String) {
        let me = self.clone();
        me.progress.lock().unwrap().insert(id.clone(), 0);
        self.runtime.spawn(async move {
            let Ok(_slot) = me.slots.acquire().await else { return };
            let result = me.fetch(&id).await;
            // Cancelled meanwhile: nothing to record.
            if me.progress.lock().unwrap().remove(&id).is_some() {
                me.store.update(|d| {
                    if let Some(x) = d.downloads.get_mut(&id) {
                        match result {
                            Ok((file, bytes)) => {
                                x.done = true;
                                x.file = file;
                                x.bytes = bytes;
                            }
                            Err(_) => x.failed = true,
                        }
                    }
                });
            }
            (me.changed)();
        });
    }

    async fn fetch(&self, id: &str) -> Result<(String, u64), String> {
        let wanted = || self.progress.lock().unwrap().contains_key(id);
        if !wanted() {
            return Err("cancelled".into());
        }
        let (mut bytes, len, _) = self.streams.chunk(id, 0).await.map_err(|e| e.message)?;
        for index in 1..len.div_ceil(CHUNK) {
            if !wanted() {
                return Err("cancelled".into());
            }
            let (more, now, _) = self.streams.chunk(id, index).await.map_err(|e| e.message)?;
            if now != len {
                return Err("The song changed while downloading".into());
            }
            bytes.extend(more);
            if let Some(p) = self.progress.lock().unwrap().get_mut(id) {
                *p = (bytes.len() as u64 * 100 / len) as u8;
            }
            (self.changed)();
        }
        let file = format!("{id}.m4a");
        std::fs::write(self.dir.join(&file), &bytes).map_err(|e| e.to_string())?;
        self.cover(id).await;
        Ok((file, bytes.len() as u64))
    }

    async fn cover(&self, id: &str) {
        let url = self.store.data().downloads.get(id).and_then(|d| d.song.thumbnail.clone());
        let Some(url) = url else { return };
        if let Ok(res) = self.http.get(crate::images::sized(&url, 544)).send().await {
            if res.status().is_success() {
                if let Ok(bytes) = res.bytes().await {
                    let _ = std::fs::write(self.dir.join(format!("{id}.jpg")), &bytes);
                }
            }
        }
    }
}
