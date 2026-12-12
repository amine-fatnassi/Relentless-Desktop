//! Everything kept on this PC: settings, the signed-in session, history and the small lists.
use crate::models::Song;
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// "system", "light" or "dark".
    pub theme: String,
    pub data_saver: bool,
    pub fresh_radio: bool,
    pub own_in_radio: bool,
    pub keep_history: bool,
    pub offline_to_downloads: bool,
    pub close_to_tray: bool,
    pub music_folder: Option<String>,
    pub volume: f32,
    /// How songs are listed: "list", "compact" or "grid".
    pub song_view: String,
    /// How playlists, albums and artists are listed: "grid" or "list".
    pub card_view: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: "system".into(),
            data_saver: false,
            fresh_radio: true,
            own_in_radio: true,
            keep_history: true,
            offline_to_downloads: false,
            close_to_tray: true,
            music_folder: None,
            volume: 1.0,
            song_view: "list".into(),
            card_view: "grid".into(),
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Account {
    pub cookie: String,
    pub visitor_data: String,
    /// "brand||user" for a brand channel, "user||" for the account's own channel.
    pub data_sync_id: String,
    pub auth_user: u32,
    pub name: String,
    pub email: String,
    pub avatar: String,
    pub channel_chosen: bool,
}

impl Account {
    pub fn signed_in(&self) -> bool {
        self.cookie.contains("SAPISID=") || self.cookie.contains("__Secure-3PAPISID=")
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedCollection {
    pub id: String,
    pub album: bool,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub song_ids: Vec<String>,
    pub saved_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Download {
    pub song: Song,
    pub done: bool,
    pub failed: bool,
    /// File name inside the downloads folder, once done.
    pub file: String,
    pub bytes: u64,
    pub added_at: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Play {
    pub song: Song,
    pub at: i64,
    pub ms: i64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    pub settings: Settings,
    pub account: Account,
    pub saved: Vec<SavedCollection>,
    /// When music was last played from each playlist or album.
    pub played: HashMap<String, i64>,
    pub searches: Vec<String>,
    /// The audio format each song was first played in, so cached bytes are never mixed.
    pub itags: HashMap<String, u32>,
    pub downloads: HashMap<String, Download>,
}

pub struct Store {
    pub dir: PathBuf,
    data: Mutex<Data>,
    history: Mutex<Vec<Play>>,
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Writes through a temporary file, so a crash never leaves half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

/// The session cookie is encrypted for this Windows user (DPAPI) on disk.
fn dpapi(input: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let in_blob = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    // SAFETY: both blobs are valid for the call; the output is copied and then freed as the API asks.
    unsafe {
        let ok = if protect {
            CryptProtectData(&in_blob, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        } else {
            CryptUnprotectData(&in_blob, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), 0, &mut out)
        };
        if ok == 0 {
            return None;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData as _);
        Some(bytes)
    }
}

impl Store {
    pub fn open(dir: PathBuf) -> Store {
        let _ = std::fs::create_dir_all(&dir);
        let mut data: Data = std::fs::read(dir.join("state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        data.account.cookie = B64
            .decode(&data.account.cookie)
            .ok()
            .and_then(|b| dpapi(&b, false))
            .and_then(|b| String::from_utf8(b).ok())
            .unwrap_or_default();
        let history = std::fs::read_to_string(dir.join("history.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        Store { dir, data: Mutex::new(data), history: Mutex::new(history) }
    }

    pub fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn account(&self) -> Account {
        self.data().account.clone()
    }

    pub fn settings(&self) -> Settings {
        self.data().settings.clone()
    }

    /// Changes the data and saves it.
    pub fn update<R>(&self, change: impl FnOnce(&mut Data) -> R) -> R {
        let mut data = self.data();
        let result = change(&mut data);
        let cookie = data.account.cookie.clone();
        data.account.cookie = if cookie.is_empty() {
            String::new()
        } else {
            dpapi(cookie.as_bytes(), true).map(|b| B64.encode(b)).unwrap_or_default()
        };
        if let Ok(bytes) = serde_json::to_vec(&*data) {
            let _ = write_atomic(&self.dir.join("state.json"), &bytes);
        }
        data.account.cookie = cookie;
        result
    }

    pub fn history(&self) -> MutexGuard<'_, Vec<Play>> {
        self.history.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A play counts once the song was heard for 30 seconds or half its length.
    pub fn record(&self, play: Play) {
        let counts = play.ms >= 30_000 || (play.song.duration_sec > 0 && play.ms >= play.song.duration_sec as i64 * 500);
        if !counts || !self.settings().keep_history {
            return;
        }
        let mut history = self.history();
        if let (Ok(line), Ok(mut f)) = (
            serde_json::to_string(&play),
            std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join("history.jsonl")),
        ) {
            let _ = writeln!(f, "{line}");
        }
        history.push(play);
    }

    pub fn clear_history(&self) {
        self.history().clear();
        let _ = std::fs::remove_file(self.dir.join("history.jsonl"));
    }
}
