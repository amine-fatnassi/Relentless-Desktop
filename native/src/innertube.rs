//! Client for YouTube Music's private "InnerTube" API. Ported from the Android app's InnerTube.kt (from Prism,
//! GPL-3.0-or-later). Signed-in requests carry the session cookies plus a SAPISIDHASH header.
use crate::json::J;
use crate::store::{Account, Store};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const BASE: &str = "https://music.youtube.com/youtubei/v1/";
pub const ORIGIN: &str = "https://music.youtube.com";
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36";
/// The YouTube Music Android app's version, whose lyrics pages carry time-synced lines.
const ANDROID_MUSIC_VERSION: &str = "7.27.52";
const VISIONOS_VERSION: &str = "1.02";

#[derive(Debug)]
pub struct Error {
    pub message: String,
    /// The HTTP status YouTube answered with; 0 when the request never got an answer.
    pub code: u16,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        let message = if e.is_connect() || e.is_timeout() { "No internet connection".into() } else { e.without_url().to_string() };
        Error { message, code: 0 }
    }
}

pub fn fail(message: impl Into<String>) -> Error {
    Error { message: message.into(), code: 0 }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct InnerTube {
    pub http: reqwest::Client,
    store: Arc<Store>,
    version: Mutex<String>,
    version_checked: AtomicBool,
    /// Set after YouTube refused a request as "invalid argument" and the plain one went through.
    plain: AtomicBool,
    vision_visitor: Mutex<Option<String>>,
    locale: (String, String),
}

fn locale() -> (String, String) {
    let tag = sys_locale::get_locale().unwrap_or_default();
    let mut parts = tag.split(['-', '_']);
    let lang = parts.next().unwrap_or("").to_lowercase();
    let country = parts.last().unwrap_or("").to_uppercase();
    let alpha = |s: &str, lo: usize, hi: usize| (lo..=hi).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic());
    (
        if alpha(&lang, 2, 3) { lang } else { "en".into() },
        if alpha(&country, 2, 2) { country } else { "US".into() },
    )
}

fn sapisid(cookie: &str) -> Option<&str> {
    cookie.split(';').map(str::trim).find_map(|p| p.strip_prefix("SAPISID=").or_else(|| p.strip_prefix("__Secure-3PAPISID=")))
}

/// Same scheme as ytmusicapi's browser auth.
fn authorization(cookie: &str) -> Option<String> {
    let id = sapisid(cookie)?;
    let ts = chrono::Utc::now().timestamp();
    let hash = Sha1::digest(format!("{ts} {id} {ORIGIN}").as_bytes());
    Some(format!("SAPISIDHASH {ts}_{}", hex(&hash)))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn between<'a>(text: &'a str, start: &str) -> Option<&'a str> {
    let rest = &text[text.find(start)? + start.len()..];
    Some(&rest[..rest.find('"')?])
}

async fn read_json(response: reqwest::Response) -> Result<Value> {
    let status = response.status();
    let text = response.text().await?;
    let value: Option<Value> = serde_json::from_str(&text).ok();
    if !status.is_success() {
        let message = value.as_ref().and_then(|v| v.s("/error/message")).map(String::from);
        return Err(Error { message: message.unwrap_or_else(|| format!("YouTube Music returned HTTP {}", status.as_u16())), code: status.as_u16() });
    }
    value.ok_or_else(|| fail("YouTube Music sent something unreadable"))
}

fn merge(mut context: Value, body: &Value) -> Value {
    if let (Some(target), Some(extra)) = (context.as_object_mut(), body.as_object()) {
        target.extend(extra.clone());
    }
    context
}

impl InnerTube {
    pub fn new(http: reqwest::Client, store: Arc<Store>) -> InnerTube {
        let _ = std::fs::create_dir_all(store.dir.join("pages"));
        InnerTube {
            http,
            store,
            version: Mutex::new("1.20260928.13.00".into()),
            version_checked: AtomicBool::new(false),
            plain: AtomicBool::new(false),
            vision_visitor: Mutex::new(None),
            locale: locale(),
        }
    }

    pub fn signed_in(&self) -> bool {
        self.store.account().signed_in()
    }

    fn hl_gl(&self) -> (String, String) {
        if self.plain.load(Ordering::Relaxed) { ("en".into(), "US".into()) } else { self.locale.clone() }
    }

    fn version(&self) -> String {
        self.version.lock().unwrap().clone()
    }

    fn context(&self, a: &Account, anonymous: bool, us: bool) -> Value {
        let plain = self.plain.load(Ordering::Relaxed);
        let (hl, gl) = if us { ("en".into(), "US".into()) } else { self.hl_gl() };
        let mut client = json!({
            "clientName": "WEB_REMIX", "clientVersion": self.version(), "hl": hl, "gl": gl,
            "platform": "DESKTOP", "userAgent": USER_AGENT,
        });
        if !a.visitor_data.is_empty() && !plain && !us {
            client["visitorData"] = json!(a.visitor_data);
        }
        let mut user = json!({});
        if a.signed_in() && !anonymous && !plain {
            // A brand channel's id when one is in use (DATASYNC_ID "brand||user").
            if let Some((brand, rest)) = a.data_sync_id.split_once("||") {
                if !brand.is_empty() && !rest.trim().is_empty() {
                    user["onBehalfOfUser"] = json!(brand);
                }
            }
        }
        json!({ "context": { "client": client, "user": user } })
    }

    fn web(&self, url: &str, a: &Account, anonymous: bool, us: bool) -> reqwest::RequestBuilder {
        let mut r = self
            .http
            .post(url)
            .header("User-Agent", USER_AGENT)
            .header("Origin", ORIGIN)
            .header("Referer", format!("{ORIGIN}/"))
            .header("X-Origin", ORIGIN)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", self.version());
        if !a.visitor_data.is_empty() && !self.plain.load(Ordering::Relaxed) && !us {
            r = r.header("X-Goog-Visitor-Id", &a.visitor_data);
        }
        if a.signed_in() && !anonymous {
            r = r.header("Cookie", &a.cookie).header("X-Goog-AuthUser", a.auth_user.to_string());
            if let Some(auth) = authorization(&a.cookie) {
                r = r.header("Authorization", auth);
            }
        }
        r
    }

    async fn page(&self, cookie: Option<&str>) -> Result<String> {
        let mut r = self.http.get(ORIGIN).header("User-Agent", USER_AGENT);
        if let Some(c) = cookie {
            r = r.header("Cookie", c);
        }
        Ok(r.send().await?.text().await?)
    }

    /// Reads the live web client version (and a visitor id) once, so requests look like today's web app.
    async fn ensure_version(&self) {
        if self.version_checked.load(Ordering::Relaxed) {
            return;
        }
        let Ok(html) = self.page(None).await else { return };
        if let Some(v) = between(&html, "\"INNERTUBE_CLIENT_VERSION\":\"") {
            *self.version.lock().unwrap() = v.into();
        }
        if self.store.account().visitor_data.is_empty() {
            if let Some(v) = between(&html, "\"VISITOR_DATA\":\"") {
                self.store.update(|d| d.account.visitor_data = v.into());
            }
        }
        self.version_checked.store(true, Ordering::Relaxed);
    }

    /// VISITOR_DATA and DATASYNC_ID for a freshly signed-in cookie.
    pub async fn session_info(&self, cookie: &str) -> (Option<String>, Option<String>) {
        let Ok(html) = self.page(Some(cookie)).await else { return (None, None) };
        (
            between(&html, "\"VISITOR_DATA\":\"").map(Into::into),
            between(&html, "\"DATASYNC_ID\":\"").map(Into::into),
        )
    }

    /// Pages (browse, next) are kept as they come in, per account, and shown again when there's no connection.
    pub async fn post(&self, endpoint: &str, body: Value, query: &str) -> Result<Value> {
        let a = self.store.account();
        let kept = (endpoint == "browse" || endpoint == "next").then(|| {
            let key = format!("{endpoint}|{query}|{body}|{}|{}|{}", sapisid(&a.cookie).unwrap_or(""), a.data_sync_id, a.auth_user);
            self.store.dir.join("pages").join(hex(&Sha1::digest(key.as_bytes())))
        });
        match self.post_online(endpoint, &body, query).await {
            Ok(res) => {
                if let Some(path) = &kept {
                    let _ = std::fs::write(path, res.to_string());
                }
                Ok(res)
            }
            Err(e) if e.code == 0 => kept
                .and_then(|p| std::fs::read(p).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .ok_or(e),
            Err(e) => Err(e),
        }
    }

    async fn post_online(&self, endpoint: &str, body: &Value, query: &str) -> Result<Value> {
        self.ensure_version().await;
        match self.post_once(endpoint, body, query, false, false).await {
            Err(e) if e.code == 400 && !self.plain.load(Ordering::Relaxed) => {
                self.plain.store(true, Ordering::Relaxed);
                match self.post_once(endpoint, body, query, false, false).await {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        self.plain.store(false, Ordering::Relaxed);
                        Err(e)
                    }
                }
            }
            other => other,
        }
    }

    /// Without the account: searches (so every keystroke doesn't land in the account's search history).
    pub async fn post_anonymous(&self, endpoint: &str, body: Value, query: &str, us: bool) -> Result<Value> {
        self.ensure_version().await;
        self.post_once(endpoint, &body, query, true, us).await
    }

    async fn post_once(&self, endpoint: &str, body: &Value, query: &str, anonymous: bool, us: bool) -> Result<Value> {
        let a = self.store.account();
        let payload = merge(self.context(&a, anonymous, us), body);
        let url = format!("{BASE}{endpoint}?prettyPrint=false{query}");
        read_json(self.web(&url, &a, anonymous, us).json(&payload).send().await?).await
    }

    /// The channels of the Google account at `auth_user` in this session; None when there's none at that index.
    pub async fn accounts_list(&self, auth_user: u32) -> Option<Value> {
        self.ensure_version().await;
        let a = self.store.account();
        let auth = authorization(&a.cookie)?;
        let url = format!("{BASE}account/accounts_list?prettyPrint=false");
        let response = self
            .web(&url, &a, true, false)
            .header("Cookie", &a.cookie)
            .header("Authorization", auth)
            .header("X-Goog-AuthUser", auth_user.to_string())
            .json(&self.context(&a, true, false))
            .send()
            .await
            .ok()?;
        read_json(response).await.ok()
    }

    /// As the YouTube Music Android app (anonymously): its lyrics pages carry time-synced lines.
    pub async fn android_post(&self, endpoint: &str, body: Value) -> Result<Value> {
        let (hl, gl) = self.hl_gl();
        let payload = merge(
            json!({ "context": { "client": {
                "clientName": "ANDROID_MUSIC", "clientVersion": ANDROID_MUSIC_VERSION, "androidSdkVersion": 30,
                "osName": "Android", "osVersion": "11", "hl": hl, "gl": gl,
            }}}),
            &body,
        );
        let response = self
            .http
            .post(format!("{BASE}{endpoint}?prettyPrint=false"))
            .header("User-Agent", format!("com.google.android.apps.youtube.music/{ANDROID_MUSIC_VERSION} (Linux; U; Android 11) gzip"))
            .header("X-YouTube-Client-Name", "21")
            .header("X-YouTube-Client-Version", ANDROID_MUSIC_VERSION)
            .json(&payload)
            .send()
            .await?;
        read_json(response).await
    }

    async fn vision_post(&self, endpoint: &str, body: &Value, visitor: Option<&str>) -> Result<Value> {
        let (hl, gl) = self.hl_gl();
        let mut client = json!({
            "clientName": "VISIONOS", "clientVersion": VISIONOS_VERSION, "clientScreen": "WATCH", "platform": "MOBILE",
            "deviceMake": "Apple", "deviceModel": "RealityDevice14,1", "osName": "visionOS", "osVersion": "25.6.0.23O471",
            "hl": hl, "gl": gl, "utcOffsetMinutes": 0,
        });
        if let Some(v) = visitor {
            client["visitorData"] = json!(v);
        }
        let payload = merge(json!({ "context": { "client": client } }), body);
        let mut r = self
            .http
            .post(format!("https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false"))
            .header("User-Agent", format!("com.google.visionos.youtube/{VISIONOS_VERSION}(RealityDevice14,1; U; CPU visionOS 25_6_0 like Mac OS X; {gl})"))
            .header("X-Goog-Api-Format-Version", "2")
            .header("X-YouTube-Client-Name", "101")
            .header("X-YouTube-Client-Version", VISIONOS_VERSION)
            .json(&payload);
        if let Some(v) = visitor {
            r = r.header("X-Goog-Visitor-Id", v);
        }
        read_json(r.send().await?).await
    }

    async fn vision_visitor(&self) -> Result<String> {
        if let Some(v) = self.vision_visitor.lock().unwrap().clone() {
            return Ok(v);
        }
        let res = self.vision_post("visitor_id", &json!({}), None).await?;
        let v = res.s("/responseContext/visitorData").ok_or_else(|| fail("No visitor id"))?.to_string();
        *self.vision_visitor.lock().unwrap() = Some(v.clone());
        Ok(v)
    }

    /// A song's player response as YouTube's visionOS app: one quick request whose links need no solving.
    pub async fn vision_player(&self, video_id: &str) -> Result<Value> {
        let body = json!({ "videoId": video_id, "contentCheckOk": true, "racyCheckOk": true });
        let visitor = self.vision_visitor().await?;
        let res = self.vision_post("player", &body, Some(&visitor)).await?;
        let bot = res.s("/playabilityStatus/status") == Some("LOGIN_REQUIRED")
            && res.s("/playabilityStatus/reason").is_some_and(|r| r.to_lowercase().contains("bot"));
        if !bot {
            return Ok(res);
        }
        *self.vision_visitor.lock().unwrap() = None;
        let visitor = self.vision_visitor().await?;
        self.vision_post("player", &body, Some(&visitor)).await
    }
}
