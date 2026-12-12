//! The services everything shares, and the few operations that span more than one of them.
use crate::downloads::Downloads;
use crate::innertube::InnerTube;
use crate::local::Local;
use crate::models::Song;
use crate::radio;
use crate::store::{now_ms, SavedCollection, Store};
use crate::stream::Streams;
use crate::ytm::YtMusic;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct Core {
    pub store: Arc<Store>,
    pub ytm: YtMusic,
    pub streams: Arc<Streams>,
    pub downloads: Arc<Downloads>,
    pub local: Local,
    pub http: reqwest::Client,
    pub runtime: tokio::runtime::Handle,
}

/// Where the app keeps its data. Tests point `RELENTLESS_DATA` somewhere else.
pub fn data_dir() -> PathBuf {
    std::env::var_os("RELENTLESS_DATA").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_else(|| ".".into())).join("com.relentless.desktop")
    })
}

/// The bundled yt-dlp and QuickJS are copied next to the data, where yt-dlp can update itself.
fn tools(data: &std::path::Path) -> PathBuf {
    let tools = data.join("tools");
    let _ = std::fs::create_dir_all(&tools);
    let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("bin")));
    #[allow(unused_mut)]
    let mut bundled: Vec<PathBuf> = beside.into_iter().collect();
    // Run from source, they sit in the project.
    #[cfg(debug_assertions)]
    bundled.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("bin"));
    for name in ["yt-dlp.exe", "qjs.exe"] {
        if !tools.join(name).exists() {
            if let Some(from) = bundled.iter().map(|d| d.join(name)).find(|p| p.exists()) {
                let _ = std::fs::copy(from, tools.join(name));
            }
        }
    }
    tools
}

pub struct Queue {
    pub songs: Vec<Song>,
    pub continuation: Option<String>,
}

#[derive(Default)]
pub struct Radio {
    /// With a seed it's that song's radio, which gets the freshness settings and the listener's own picks.
    pub seed: Option<Song>,
    pub video_id: Option<String>,
    pub playlist_id: Option<String>,
    pub params: Option<String>,
    pub continuation: Option<String>,
    pub in_queue: Vec<String>,
}

impl Core {
    pub fn new(runtime: tokio::runtime::Handle, changed: impl Fn() + Send + Sync + 'static) -> Result<Arc<Core>, String> {
        let dir = data_dir();
        let store = Arc::new(Store::open(dir.clone()));
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(40))
            .build()
            .map_err(|e| e.to_string())?;
        let api = Arc::new(InnerTube::new(http.clone(), store.clone()));
        let streams = Arc::new(Streams::new(api.clone(), store.clone(), tools(&dir)));
        let downloads = Downloads::new(runtime.clone(), store.clone(), streams.clone(), http.clone(), Box::new(changed));
        Ok(Arc::new(Core { store, ytm: YtMusic::new(api), streams, downloads, local: Local::default(), http, runtime }))
    }

    /// Work done once the app is up: unfinished downloads, and yt-dlp's weekly update.
    pub fn background(self: &Arc<Core>) {
        self.downloads.resume();
        let stamp = self.store.dir.join("tools").join("updated");
        let stale = std::fs::metadata(&stamp)
            .and_then(|m| m.modified())
            .map_or(true, |t| t.elapsed().map_or(true, |e| e > Duration::from_secs(7 * 86_400)));
        if stale {
            let streams = self.streams.clone();
            self.runtime.spawn(async move {
                streams.update_ytdlp().await;
                let _ = std::fs::write(stamp, "");
            });
        }
    }

    pub async fn radio(&self, r: Radio) -> Result<Queue, String> {
        let next = self
            .ytm
            .next(r.video_id.as_deref(), r.playlist_id.as_deref(), r.params.as_deref(), r.continuation.as_deref())
            .await
            .map_err(|e| e.message)?;
        // A mix played from its card keeps YouTube's order.
        if r.seed.is_none() && r.continuation.is_none() {
            return Ok(Queue { songs: next.songs, continuation: next.continuation });
        }
        let prefs = self.store.settings();
        let in_queue: HashSet<String> = r.in_queue.into_iter().collect();
        let history = self.store.history();
        let own = match &r.seed {
            Some(seed) if prefs.own_in_radio => radio::own_picks(seed, &history),
            _ => vec![],
        };
        let since = now_ms() - radio::HEARD_HOURS * 3_600_000;
        let heard: HashSet<String> = if prefs.fresh_radio {
            history.iter().rev().take_while(|p| p.at >= since).map(|p| p.song.id.clone()).collect()
        } else {
            HashSet::new()
        };
        drop(history);
        let songs = if !prefs.fresh_radio && own.is_empty() {
            next.songs.into_iter().filter(|x| !in_queue.contains(&x.id)).collect()
        } else {
            radio::arrange(next.songs, own, &heard, &in_queue, prefs.fresh_radio)
        };
        Ok(Queue { songs, continuation: next.continuation })
    }

    /// The last songs heard, newest first, each once.
    pub fn recent(&self, limit: usize) -> Vec<Song> {
        let mut seen = HashSet::new();
        self.store.history().iter().rev().filter(|p| seen.insert(p.song.id.clone())).take(limit).map(|p| p.song.clone()).collect()
    }

    /// Saves a playlist or album and all its songs for offline.
    pub fn download_collection(&self, id: &str, album: bool, title: &str, subtitle: &str, thumbnail: Option<String>, songs: Vec<Song>) {
        let collection = SavedCollection {
            id: id.into(),
            album,
            title: title.into(),
            subtitle: subtitle.into(),
            thumbnail,
            song_ids: songs.iter().map(|x| x.id.clone()).collect(),
            saved_at: now_ms(),
        };
        self.store.update(|d| {
            d.saved.retain(|c| c.id != id);
            d.saved.insert(0, collection);
        });
        self.downloads.add(songs);
    }

    /// Removes a saved playlist or album; songs another one holds stay. `cancel`: only the unfinished ones go.
    pub fn collection_remove(&self, id: &str, cancel: bool) {
        let ids: Vec<String> = self.store.update(|d| {
            let Some(at) = d.saved.iter().position(|c| c.id == id) else { return vec![] };
            let gone = d.saved.remove(at);
            let kept: HashSet<&String> = d.saved.iter().flat_map(|c| &c.song_ids).collect();
            gone.song_ids
                .into_iter()
                .filter(|x| !kept.contains(x) && !(cancel && d.downloads.get(x).is_some_and(|y| y.done)))
                .collect()
        });
        self.downloads.remove(&ids);
    }

    pub async fn delete_playlist(&self, id: &str) -> Result<(), String> {
        self.ytm.delete_playlist(id).await.map_err(|e| e.message)?;
        let id = id.trim_start_matches("VL").to_string();
        self.store.update(|d| d.saved.retain(|c| c.id.trim_start_matches("VL") != id));
        Ok(())
    }

    /// The newest GitHub release that carries a Windows installer, when it's newer than this one: (version, page).
    pub async fn check_update(&self) -> Result<Option<(String, String)>, String> {
        let res = self
            .http
            .get("https://api.github.com/repos/amine-fatnassi/Relentless-Desktop/releases?per_page=30")
            .header("User-Agent", "Relentless-desktop")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err("GitHub didn't answer".into());
        }
        let releases: Value = serde_json::from_str(&res.text().await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        Ok(releases.as_array().into_iter().flatten().find_map(|r| {
            let installer = r["assets"].as_array()?.iter().any(|a| a["name"].as_str().is_some_and(|n| n.ends_with(".exe")));
            let version = r["tag_name"].as_str()?.trim_start_matches("desktop-").trim_start_matches('v');
            let page = r["html_url"].as_str().filter(|u| u.starts_with("https://github.com/"))?;
            (installer && newer(version, env!("CARGO_PKG_VERSION"))).then(|| (version.to_string(), page.to_string()))
        }))
    }
}

fn newer(latest: &str, current: &str) -> bool {
    let parts = |v: &str| v.trim_start_matches('v').split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    parts(latest) > parts(current)
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions() {
        assert!(super::newer("1.7.0", "1.6.0") && super::newer("v1.10.0", "1.9.9"));
        assert!(!super::newer("1.6.0", "1.6.0"));
    }
}
