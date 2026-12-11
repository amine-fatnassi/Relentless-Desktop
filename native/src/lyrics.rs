//! Lyrics from YouTube Music and LRCLIB, best first: synced beats plain. What's found is kept on disk.
use crate::json::J;
use crate::models::Song;
use crate::ytm::YtMusic;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Line {
    pub time_ms: u64,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub synced: bool,
    pub source: String,
}

/// LRC: "[mm:ss.xx]text" lines; a line may carry several times.
pub fn parse_lrc(text: &str) -> Vec<Line> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim_start();
        let mut times = Vec::new();
        while let Some((tag, after)) = rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
            let Some((min, sec)) = tag.split_once(':') else { break };
            let (sec, frac) = sec.split_once(['.', ':']).unwrap_or((sec, ""));
            let (Ok(min), Ok(sec)) = (min.parse::<u64>(), sec.parse::<u64>()) else { break };
            let frac: String = frac.chars().take(3).collect();
            let ms = frac.parse::<u64>().unwrap_or(0) * 10u64.pow(3 - frac.len() as u32);
            times.push(min * 60_000 + sec * 1000 + ms);
            rest = after;
        }
        out.extend(times.into_iter().map(|time_ms| Line { time_ms, text: rest.trim().to_string() }));
    }
    out.sort_by_key(|l| l.time_ms);
    out
}

fn plain(text: &str, source: &str) -> Option<Lyrics> {
    let lines: Vec<Line> = text.lines().map(|l| Line { time_ms: 0, text: l.trim().into() }).collect();
    lines.iter().any(|l| !l.text.is_empty()).then(|| Lyrics { lines, synced: false, source: source.into() })
}

fn synced(lines: Vec<Line>, source: &str) -> Option<Lyrics> {
    (!lines.is_empty()).then(|| Lyrics { lines, synced: true, source: source.into() })
}

/// "Song (Official Video) [Remastered]" → "Song": LRCLIB lists the plain title.
fn clean_title(t: &str) -> String {
    const NOISE: [&str; 6] = ["official", "video", "audio", "lyric", "visualizer", "remaster"];
    let mut out = t.to_string();
    let mut from = 0;
    while let Some(open) = out[from..].find(['(', '[']).map(|i| i + from) {
        let Some(close) = out[open..].find([')', ']']).map(|i| i + open) else { break };
        let inside = out[open..close].to_lowercase();
        if NOISE.iter().any(|n| inside.contains(n)) {
            out.replace_range(open..=close, "");
            from = open;
        } else {
            from = close + 1;
        }
    }
    out.trim().to_string()
}

async fn lrclib(http: &reqwest::Client, song: &Song) -> Option<Lyrics> {
    let artist = song.artists.first()?.name.clone();
    let title = clean_title(&song.title);
    let call = |path: &'static str, query: Vec<(&'static str, String)>| async move {
        let res = http
            .get(format!("https://lrclib.net/api/{path}"))
            .query(&query)
            .header("User-Agent", "Relentless (desktop music player)")
            .send()
            .await
            .ok()?;
        if !res.status().is_success() {
            return None;
        }
        serde_json::from_str::<Value>(&res.text().await.ok()?).ok()
    };
    // Within 4 seconds of the song's length: otherwise it's likely another version's.
    let fits = |o: &Value| {
        o.at("/duration").and_then(Value::as_f64).is_none_or(|d| song.duration_sec == 0 || (d - song.duration_sec as f64).abs() <= 4.0)
    };
    let mut query = vec![("track_name", title.clone()), ("artist_name", artist.clone())];
    if song.duration_sec > 0 {
        query.push(("duration", song.duration_sec.to_string()));
    }
    let hit = match call("get", query).await.filter(|o| o.is_object() && fits(o)) {
        Some(h) => h,
        None => {
            let list = call("search", vec![("track_name", title), ("artist_name", artist)]).await?;
            let found: Vec<&Value> = list.as_array()?.iter().filter(|o| fits(o)).collect();
            (*found.iter().find(|o| o.s("/syncedLyrics").is_some()).or_else(|| found.first())?).clone()
        }
    };
    hit.s("/syncedLyrics")
        .and_then(|t| synced(parse_lrc(t), "LRCLIB"))
        .or_else(|| hit.s("/plainLyrics").and_then(|t| plain(t, "LRCLIB")))
}

pub async fn get(ytm: &YtMusic, dir: &Path, song: &Song) -> Option<Lyrics> {
    let file = dir.join(format!("{}.json", song.id.replace(':', "_")));
    if let Some(saved) = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return Some(saved);
    }
    let local = song.id.starts_with("local:");
    let browse_id = if local { None } else { ytm.next(Some(&song.id), None, None, None).await.ok().and_then(|n| n.lyrics_browse_id) };
    let mut found = None;
    if let Some(id) = &browse_id {
        let lines = ytm.synced_lyrics(id).await.unwrap_or_default();
        found = synced(lines.into_iter().map(|(time_ms, text)| Line { time_ms, text }).collect(), "YouTube Music");
    }
    if found.is_none() {
        let other = lrclib(&ytm.api.http, song).await;
        found = match (other, &browse_id) {
            (Some(l), _) if l.synced => Some(l),
            (other, Some(id)) => ytm.lyrics(id).await.ok().flatten().and_then(|t| plain(&t, "YouTube Music")).or(other),
            (other, None) => other,
        };
    }
    if let (Some(l), Ok(())) = (&found, std::fs::create_dir_all(dir)) {
        if let Ok(bytes) = serde_json::to_vec(l) {
            let _ = std::fs::write(file, bytes);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_and_titles() {
        let lines = parse_lrc("[ar:x]\n[00:12.50][01:00.1]Hi\n[00:02]First");
        assert_eq!(lines.iter().map(|l| (l.time_ms, l.text.as_str())).collect::<Vec<_>>(), vec![(2000, "First"), (12500, "Hi"), (60100, "Hi")]);
        assert_eq!(clean_title("Song (feat. X) (Official Video) [Remastered]"), "Song (feat. X)");
    }
}
