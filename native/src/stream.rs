//! Finds a song's audio link and reads it in 1 MB pieces, cached on disk. Ported from the Android app's
//! StreamResolver.kt and ChunkedStreams.kt (from Prism, GPL-3.0-or-later); yt-dlp stands in for NewPipeExtractor.
//! AAC only: it is what the app decodes.
use crate::innertube::{fail, InnerTube, Result, USER_AGENT};
use crate::json::J;
use crate::store::{now_ms, Store};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

pub const CHUNK: u64 = 1 << 20;
/// How much of the start of a song is fetched first, to be playing before the first full piece has arrived.
const HEAD: u64 = 64 << 10;
const CACHE_LIMIT: u64 = 512 << 20;

#[derive(Clone, Debug)]
pub struct Resolved {
    pub url: String,
    pub mime: String,
    pub len: u64,
    expires_at: i64,
    direct: bool,
    pub itag: u32,
    duration_sec: u32,
    user_agent: String,
}

/// The remembered format if it's still offered, else the best (data saver: the smallest).
fn pick<'a>(list: &[&'a Value], itag_of: impl Fn(&Value) -> u32, score: impl Fn(&Value) -> u64, remembered: Option<u32>, saver: bool) -> Option<&'a Value> {
    if let Some(f) = list.iter().find(|f| Some(itag_of(f)) == remembered) {
        return Some(f);
    }
    let it = list.iter().copied();
    if saver { it.min_by_key(|f| score(f)) } else { it.max_by_key(|f| score(f)) }
}

fn has_n_param(url: &str) -> bool {
    url.contains("?n=") || url.contains("&n=")
}

fn expiry(url: &str) -> i64 {
    url.split(['?', '&'])
        .find_map(|p| p.strip_prefix("expire=")?.parse::<i64>().ok())
        .map_or_else(|| now_ms() + 3_600_000, |s| s * 1000 - 600_000)
}

pub struct Streams {
    api: Arc<InnerTube>,
    store: Arc<Store>,
    tools: PathBuf,
    cache_dir: PathBuf,
    links: Mutex<HashMap<String, Resolved>>,
    /// One lookup per song at a time.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    direct_off_until: AtomicI64,
    direct_refused: Mutex<HashSet<String>>,
}

impl Streams {
    pub fn new(api: Arc<InnerTube>, store: Arc<Store>, tools: PathBuf) -> Streams {
        let cache_dir = store.dir.join("cache");
        let _ = std::fs::create_dir_all(&cache_dir);
        Streams {
            api,
            store,
            tools,
            cache_dir,
            links: Default::default(),
            locks: Default::default(),
            direct_off_until: AtomicI64::new(0),
            direct_refused: Default::default(),
        }
    }

    fn refused(&self, key: &str) {
        let Some(old) = self.links.lock().unwrap().remove(key) else { return };
        if old.direct {
            self.direct_refused.lock().unwrap().insert(key.to_string());
            // Refused once, the quick way tends to be refused for every song from this network for a while.
            self.direct_off_until.store(now_ms() + 30 * 60_000, Ordering::Relaxed);
        }
    }

    fn lock_for(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.locks.lock().unwrap().entry(key.to_string()).or_default().clone()
    }

    /// The link for a song's audio.
    pub async fn resolve(&self, id: &str) -> Result<Resolved> {
        let key = id.to_string();
        let lock = self.lock_for(&key);
        let _guard = lock.lock().await;
        if let Some(r) = self.links.lock().unwrap().get(&key) {
            if now_ms() < r.expires_at {
                return Ok(r.clone());
            }
        }
        let skip_direct = self.direct_refused.lock().unwrap().contains(&key) || now_ms() < self.direct_off_until.load(Ordering::Relaxed);
        let direct = if skip_direct { None } else { self.direct(id).await };
        let mut found = match direct {
            Some(r) => r,
            None => self.ytdlp(id).await?,
        };
        if found.len == 0 {
            found.len = self.length(&found).await?;
        }
        self.store.update(|d| d.itags.insert(id.to_string(), found.itag));
        self.links.lock().unwrap().insert(key, found.clone());
        Ok(found)
    }

    /// A song's length in seconds when its link has been looked up (0 when not known).
    pub fn duration(&self, id: &str) -> u32 {
        self.links.lock().unwrap().get(id).map_or(0, |r| r.duration_sec)
    }

    fn remembered(&self, id: &str) -> Option<u32> {
        self.store.data().itags.get(id).copied()
    }

    /// One request as YouTube's visionOS app (~0.2 s). None when it has nothing playable as it is.
    async fn direct(&self, id: &str) -> Option<Resolved> {
        let res = self.api.vision_player(id).await.ok()?;
        if res.s("/playabilityStatus/status") != Some("OK") {
            if res.s("/playabilityStatus/reason").is_some_and(|r| r.to_lowercase().contains("bot")) {
                self.direct_off_until.store(now_ms() + 30 * 60_000, Ordering::Relaxed);
            }
            return None;
        }
        let formats: Vec<&Value> = res.arr("/streamingData/adaptiveFormats").iter().collect();
        // A link that still needs YouTube's "n" or signature solved: yt-dlp does that.
        if formats.iter().any(|f| f.s("/url").is_none_or(has_n_param)) {
            return None;
        }
        let saver = self.store.settings().data_saver;
        let itag = |f: &Value| f.num("/itag").unwrap_or(0) as u32;
            let audio: Vec<&Value> = formats
                .iter()
                .copied()
                .filter(|f| f.s("/mimeType").is_some_and(|m| m.starts_with("audio/mp4")))
                .filter(|f| f.at("/audioTrack/audioIsDefault").and_then(Value::as_bool) != Some(false))
                .collect();
            let score = |f: &Value| {
                f.num("/averageBitrate").or_else(|| f.num("/bitrate")).unwrap_or(0)
            };
        let best = pick(&audio, itag, score, self.remembered(id), saver)?;
        let expires_in = res.num("/streamingData/expiresInSeconds").unwrap_or(3600) as i64;
        Some(Resolved {
            url: best.s("/url")?.into(),
            mime: best.s("/mimeType")?.split(';').next()?.into(),
            len: best.num("/contentLength").unwrap_or(0),
            expires_at: now_ms() + expires_in * 1000 - 600_000,
            direct: true,
            duration_sec: (best.num("/approxDurationMs").unwrap_or(0) / 1000) as u32,
            itag: itag(best),
            user_agent: USER_AGENT.into(),
        })
    }

    /// yt-dlp solves YouTube's signatures itself (a few seconds).
    async fn ytdlp(&self, id: &str) -> Result<Resolved> {
        let exe = self.tools.join("yt-dlp.exe");
        let qjs = self.tools.join("qjs.exe");
        let mut command = tokio::process::Command::new(&exe);
        command
            .args(["-J", "--no-playlist", "--no-warnings", "--no-js-runtimes", "--js-runtimes"])
            .arg(format!("quickjs:{}", qjs.display()))
            .arg(format!("https://www.youtube.com/watch?v={id}"))
            .creation_flags(0x0800_0000) // no console window
            .kill_on_drop(true);
        let out = tokio::time::timeout(std::time::Duration::from_secs(60), command.output())
            .await
            .map_err(|_| fail("Couldn't load this song (timed out)"))?
            .map_err(|e| fail(format!("Couldn't start yt-dlp: {e}")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            return Err(fail(if err.contains("confirm your age") {
                "This song is age-restricted".to_string()
            } else {
                err.lines().rev().find(|l| l.starts_with("ERROR")).unwrap_or("Couldn't load this song").to_string()
            }));
        }
        let info: Value = serde_json::from_slice(&out.stdout).map_err(|_| fail("Couldn't load this song"))?;
        let saver = self.store.settings().data_saver;
        let formats: Vec<&Value> = info
            .arr("/formats")
            .iter()
            .filter(|f| f.s("/protocol") == Some("https") && f.s("/url").is_some())
            .collect();
        let itag = |f: &Value| f.s("/format_id").and_then(|s| s.split('-').next()?.parse().ok()).unwrap_or(0);
        let none = |f: &Value, key: &str| f.s(key).is_none_or(|c| c == "none");
        let audio: Vec<&Value> = formats
            .iter()
            .copied()
            .filter(|f| none(f, "/vcodec") && f.s("/acodec").is_some_and(|c| c.starts_with("mp4a")) && f.s("/ext") == Some("m4a"))
            .filter(|f| f.at("/language_preference").and_then(Value::as_i64).is_none_or(|p| p >= -1))
            .collect();
        let score = |f: &Value| f.at("/abr").and_then(Value::as_f64).unwrap_or(0.0) as u64;
        let best = pick(&audio, itag, score, self.remembered(id), saver).ok_or_else(|| fail("No playable audio for this song"))?;
        let url = best.s("/url").unwrap_or_default().to_string();
        Ok(Resolved {
            expires_at: expiry(&url),
            url,
            mime: "audio/mp4".into(),
            len: best.num("/filesize").unwrap_or(0),
            direct: false,
            duration_sec: info.at("/duration").and_then(Value::as_f64).unwrap_or(0.0) as u32,
            itag: itag(best),
            user_agent: best.s("/http_headers/User-Agent").unwrap_or(USER_AGENT).into(),
        })
    }

    async fn length(&self, r: &Resolved) -> Result<u64> {
        let res = self.api.http.get(&r.url).header("User-Agent", &r.user_agent).header("Range", "bytes=0-0").send().await?;
        res.headers()
            .get("content-range")
            .and_then(|v| v.to_str().ok()?.rsplit('/').next()?.parse().ok())
            .ok_or_else(|| fail("Couldn't read the song's size"))
    }

    fn song_dir(&self, id: &str, itag: u32) -> PathBuf {
        self.cache_dir.join(format!("{id}.{itag}"))
    }

    fn cached(&self, dir: &Path, index: u64) -> Option<(Vec<u8>, u64, String)> {
        let meta = std::fs::read_to_string(dir.join("meta")).ok()?;
        let (len, mime) = meta.split_once(' ')?;
        let bytes = std::fs::read(dir.join(index.to_string())).ok()?;
        Some((bytes, len.parse().ok()?, mime.to_string()))
    }

    /// The start of a stream, as quickly as it can be had: the saved first piece, else a small slice of it.
    pub async fn head(&self, id: &str) -> Result<(Vec<u8>, u64, String)> {
        if let Some(itag) = self.remembered(id) {
            if let Some(hit) = self.cached(&self.song_dir(id, itag), 0) {
                return Ok(hit);
            }
        }
        let r = self.resolve(id).await?;
        let end = HEAD.min(r.len) - 1;
        let sep = if r.url.contains('?') { '&' } else { '?' };
        let url = format!("{}{sep}range=0-{end}", r.url);
        if let Ok(response) = self.api.http.get(url).header("User-Agent", &r.user_agent).send().await {
            if response.status().is_success() {
                if let Ok(bytes) = response.bytes().await {
                    if bytes.len() as u64 == end + 1 {
                        return Ok((bytes.to_vec(), r.len, r.mime));
                    }
                }
            }
        }
        // Refused or short: the full route knows how to get a fresh link.
        self.chunk(id, 0).await
    }

    /// The `index`th 1 MB piece of a stream, with the stream's total length and type.
    pub async fn chunk(&self, id: &str, index: u64) -> Result<(Vec<u8>, u64, String)> {
        // A piece asked for twice at once is fetched once.
        let piece = self.lock_for(&format!("{id}#{index}"));
        let _only = piece.lock().await;
        if let Some(itag) = self.remembered(id) {
            if let Some(hit) = self.cached(&self.song_dir(id, itag), index) {
                return Ok(hit);
            }
        }
        let mut last = fail("Couldn't load this song");
        // A refused or expired link gets one fresh one, in the same format when there is one.
        for _ in 0..2 {
            let r = self.resolve(id).await?;
            let start = index * CHUNK;
            if start >= r.len {
                return Err(fail("Past the end"));
            }
            let end = (start + CHUNK).min(r.len) - 1;
            let sep = if r.url.contains('?') { '&' } else { '?' };
            let url = format!("{}{sep}range={start}-{end}", r.url);
            let response = self.api.http.get(url).header("User-Agent", &r.user_agent).send().await?;
            if !response.status().is_success() {
                last = fail(format!("Stream refused: HTTP {}", response.status().as_u16()));
                self.refused(id);
                continue;
            }
            let bytes = response.bytes().await?.to_vec();
            if bytes.len() as u64 != end - start + 1 {
                last = fail("The song arrived incomplete");
                continue;
            }
            let dir = self.song_dir(id, r.itag);
            if std::fs::create_dir_all(&dir).is_ok() {
                let _ = crate::store::write_atomic(&dir.join(index.to_string()), &bytes);
                let _ = std::fs::write(dir.join("meta"), format!("{} {}", r.len, r.mime));
                if index == 0 {
                    self.trim();
                }
            }
            return Ok((bytes, r.len, r.mime));
        }
        Err(last)
    }

    /// Starts fetching pieces `from..` of a song all at once (the decoder reads through the whole file before the
    /// first sound, and one piece after another takes seconds). Long streams are fetched only in part.
    /// The first piece goes alone, so the rest don't slow down the one that is needed first.
    pub fn fetch_ahead(self: &Arc<Self>, id: &str, len: u64, from: u64) -> tokio::task::JoinHandle<()> {
        let total = len.div_ceil(CHUNK);
        let (streams, id) = (self.clone(), id.to_string());
        tokio::spawn(async move {
            let _ = streams.chunk(&id, from).await;
            let rest: Vec<_> = (from + 1..total.min(from + 16))
                .map(|index| {
                    let (streams, id) = (streams.clone(), id.clone());
                    tokio::spawn(async move {
                        let _ = streams.chunk(&id, index).await;
                    })
                })
                .collect();
            for task in rest {
                let _ = task.await;
            }
        })
    }

    /// Gets a song ready before it is asked for: its link and its pieces, saved in the play cache.
    pub async fn prefetch(self: &Arc<Self>, id: &str) {
        let Ok((_, len, _)) = self.chunk(id, 0).await else { return };
        let _ = self.fetch_ahead(id, len, 1).await;
    }

    /// Drops the least recently saved songs once the play cache passes its limit.
    fn trim(&self) {
        let Ok(entries) = std::fs::read_dir(&self.cache_dir) else { return };
        let mut songs: Vec<(std::time::SystemTime, u64, PathBuf)> = entries
            .flatten()
            .map(|e| {
                let size = std::fs::read_dir(e.path()).map(|d| d.flatten().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0);
                let when = std::fs::metadata(e.path().join("meta")).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                (when, size, e.path())
            })
            .collect();
        let mut total: u64 = songs.iter().map(|s| s.1).sum();
        songs.sort();
        for (_, size, path) in songs {
            if total <= CACHE_LIMIT {
                break;
            }
            if std::fs::remove_dir_all(path).is_ok() {
                total -= size;
            }
        }
    }

    pub fn clear_cache(&self) {
        let _ = std::fs::remove_dir_all(&self.cache_dir);
        let _ = std::fs::create_dir_all(&self.cache_dir);
    }

    /// Lets yt-dlp update itself: YouTube changes often enough that an old one stops working.
    pub async fn update_ytdlp(&self) {
        let mut command = tokio::process::Command::new(self.tools.join("yt-dlp.exe"));
        command.arg("-U").creation_flags(0x0800_0000).kill_on_drop(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(120), command.output()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the network and the bundled tools: `cargo test -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn backup_route_gives_playable_bytes() {
        let dir = std::env::temp_dir().join("relentless-live-test");
        let store = Arc::new(Store::open(dir.clone()));
        let api = Arc::new(InnerTube::new(reqwest::Client::new(), store.clone()));
        let streams = Streams::new(api, store, Path::new(env!("CARGO_MANIFEST_DIR")).join("bin"));
        let found = streams.ytdlp("dQw4w9WgXcQ").await.unwrap();
        streams.links.lock().unwrap().insert("dQw4w9WgXcQ".into(), found.clone());
        let (bytes, len, mime) = streams.chunk("dQw4w9WgXcQ", 1).await.unwrap();
        assert_eq!((bytes.len() as u64, len, mime), (CHUNK, found.len, found.mime));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn picks_format() {
        let list = [serde_json::json!({"i": 140, "s": 1280}), serde_json::json!({"i": 251, "s": 2080}), serde_json::json!({"i": 249, "s": 650})];
        let refs: Vec<&Value> = list.iter().collect();
        let itag = |f: &Value| f.num("/i").unwrap() as u32;
        let score = |f: &Value| f.num("/s").unwrap();
        assert_eq!(itag(pick(&refs, itag, score, None, false).unwrap()), 251);
        assert_eq!(itag(pick(&refs, itag, score, None, true).unwrap()), 249);
        assert_eq!(itag(pick(&refs, itag, score, Some(140), false).unwrap()), 140);
        assert!(has_n_param("https://x/videoplayback?a=1&n=abc") && !has_n_param("https://x/?sn=1"));
    }
}
