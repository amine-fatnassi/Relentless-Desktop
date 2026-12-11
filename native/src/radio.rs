//! What a radio adds to the queue, and listening stats. Radio is from Prism (GPL-3.0-or-later) by way of the
//! Android app's Radio.kt: heard songs left out, artists spread, the listener's own songs mixed in.
use crate::models::{ArtistRef, Song};
use crate::store::Play;
use chrono::{Datelike, Local, TimeZone, Timelike};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

pub const HEARD_HOURS: i64 = 4;
const PER_ARTIST: usize = 3;
const ENOUGH: usize = 8;
const SESSION_GAP_MS: i64 = 30 * 60_000;
const WINDOW: usize = 3;

pub fn arrange(youtube: Vec<Song>, own: Vec<Song>, heard: &HashSet<String>, in_queue: &HashSet<String>, fresh: bool) -> Vec<Song> {
    let candidates: Vec<Song> = youtube.into_iter().filter(|s| !in_queue.contains(&s.id)).collect();
    let theirs = if !fresh {
        candidates
    } else {
        let (old, mut new): (Vec<Song>, Vec<Song>) = candidates.into_iter().partition(|s| heard.contains(&s.id));
        if new.len() < ENOUGH {
            new.extend(old);
        }
        new
    };
    let mine = own.into_iter().filter(|s| !in_queue.contains(&s.id) && !heard.contains(&s.id));
    // About two in five of the listener's own, spread through YouTube's.
    let mut a = theirs.into_iter().peekable();
    let mut b = mine.peekable();
    let mut mixed = Vec::new();
    let mut i = 0;
    while a.peek().is_some() || b.peek().is_some() {
        let take_own = b.peek().is_some() && (a.peek().is_none() || i % 5 == 1 || i % 5 == 3);
        mixed.extend(if take_own { b.next() } else { a.next() });
        i += 1;
    }
    let mut seen = HashSet::new();
    mixed.retain(|s| seen.insert(s.id.clone()));
    spread(mixed)
}

fn key(s: &Song) -> String {
    s.artist_key().unwrap_or_else(|| s.id.clone())
}

/// At most three per artist, and the same artist never twice running when possible.
pub fn spread(songs: Vec<Song>) -> Vec<Song> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut left: Vec<Song> = songs
        .into_iter()
        .filter(|s| {
            let n = counts.entry(key(s)).or_default();
            *n += 1;
            *n <= PER_ARTIST
        })
        .collect();
    let mut out: Vec<Song> = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let last = out.last().map(key);
        let at = left.iter().position(|s| Some(key(s)) != last).unwrap_or(0);
        out.push(left.remove(at));
    }
    out
}

/// Songs played right around the seed (summed 1/distance over every sitting), then others by the same artist.
pub fn own_picks(seed: &Song, plays: &[Play]) -> Vec<Song> {
    let mut by_id: HashMap<&str, &Song> = HashMap::new();
    let mut near: HashMap<&str, f64> = HashMap::new();
    let mut start = 0;
    for i in 0..plays.len() {
        by_id.insert(&plays[i].song.id, &plays[i].song);
        if i > 0 && plays[i].at - plays[i - 1].at > SESSION_GAP_MS {
            start = i;
        }
        for j in start.max(i.saturating_sub(WINDOW))..i {
            let (x, y) = (plays[i].song.id.as_str(), plays[j].song.id.as_str());
            if x == y {
                continue;
            }
            if x == seed.id {
                *near.entry(y).or_default() += 1.0 / (i - j) as f64;
            }
            if y == seed.id {
                *near.entry(x).or_default() += 1.0 / (i - j) as f64;
            }
        }
    }
    // Once is chance; twice close by, or more, is a habit.
    let mut together: Vec<(&str, f64)> = near.into_iter().filter(|n| n.1 >= 1.5).collect();
    together.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    let mut out: Vec<Song> = together.iter().filter_map(|(id, _)| by_id.get(id).map(|s| (*s).clone())).collect();
    if let Some(artist) = seed.artist_key() {
        let mut same: HashMap<&str, (usize, &Song)> = HashMap::new();
        for p in plays {
            if p.song.id != seed.id && p.song.artist_key().as_ref() == Some(&artist) {
                let e = same.entry(&p.song.id).or_insert((0, &p.song));
                *e = (e.0 + 1, &p.song);
            }
        }
        let mut same: Vec<(usize, &Song)> = same.into_values().collect();
        same.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
        out.extend(same.into_iter().map(|s| s.1.clone()));
    }
    let mut seen = HashSet::from([seed.id.clone()]);
    out.retain(|s| seen.insert(s.id.clone()));
    out.truncate(10);
    out
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongStat {
    pub song: Song,
    pub plays: usize,
    pub ms: i64,
}

#[derive(Serialize)]
pub struct ArtistStat {
    pub artist: ArtistRef,
    pub picture: Option<String>,
    pub plays: usize,
    pub ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub total_ms: i64,
    pub plays: usize,
    pub songs: Vec<SongStat>,
    pub artists: Vec<ArtistStat>,
    pub by_hour: [i64; 24],
    pub by_day: Vec<i64>,
    pub streak: u32,
    pub distinct_songs: usize,
    pub distinct_artists: usize,
}

fn local(ms: i64) -> chrono::DateTime<Local> {
    Local.timestamp_millis_opt(ms).earliest().unwrap_or_default()
}

fn day(ms: i64) -> i32 {
    local(ms).num_days_from_ce()
}

/// `days`: the range (7, 30, 365), or None for all time.
pub fn stats(all: &[Play], days: Option<u32>, now: i64) -> Stats {
    let since = days.map_or(0, |d| now - d as i64 * 86_400_000);
    let plays: Vec<&Play> = all.iter().filter(|p| p.at >= since).collect();
    let mut songs: HashMap<&str, SongStat> = HashMap::new();
    let mut artists: HashMap<String, ArtistStat> = HashMap::new();
    let mut by_hour = [0i64; 24];
    let shown = days.unwrap_or(30).min(30) as usize;
    let mut by_day = vec![0i64; shown];
    let today = day(now);
    for p in &plays {
        let s = songs.entry(&p.song.id).or_insert_with(|| SongStat { song: p.song.clone(), plays: 0, ms: 0 });
        (s.song, s.plays, s.ms) = (p.song.clone(), s.plays + 1, s.ms + p.ms);
        if let (Some(k), Some(a)) = (p.song.artist_key(), p.song.artists.first()) {
            let e = artists.entry(k).or_insert_with(|| ArtistStat { artist: a.clone(), picture: None, plays: 0, ms: 0 });
            (e.picture, e.plays, e.ms) = (p.song.thumbnail.clone(), e.plays + 1, e.ms + p.ms);
        }
        by_hour[local(p.at).hour() as usize] += p.ms;
        let ago = (today - day(p.at)) as usize;
        if ago < shown {
            by_day[shown - 1 - ago] += p.ms;
        }
    }
    let listened: HashSet<i32> = all.iter().map(|p| day(p.at)).collect();
    let mut d = if listened.contains(&today) { today } else { today - 1 };
    let mut streak = 0;
    while listened.contains(&d) {
        streak += 1;
        d -= 1;
    }
    let (distinct_songs, distinct_artists) = (songs.len(), artists.len());
    let mut songs: Vec<SongStat> = songs.into_values().collect();
    songs.sort_by(|a, b| (b.plays, b.ms).cmp(&(a.plays, a.ms)).then(a.song.id.cmp(&b.song.id)));
    songs.truncate(50);
    let mut artists: Vec<ArtistStat> = artists.into_values().collect();
    artists.sort_by(|a, b| (b.ms, b.plays).cmp(&(a.ms, a.plays)).then(a.artist.name.cmp(&b.artist.name)));
    artists.truncate(20);
    Stats {
        total_ms: plays.iter().map(|p| p.ms).sum(),
        plays: plays.len(),
        songs,
        artists,
        by_hour,
        by_day,
        streak,
        distinct_songs,
        distinct_artists,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, artist: &str) -> Song {
        Song { id: id.into(), title: id.into(), artists: vec![ArtistRef { name: artist.into(), id: None }], ..Default::default() }
    }

    #[test]
    fn spreads_and_caps_artists() {
        let out = spread(vec![song("1", "a"), song("2", "a"), song("3", "a"), song("4", "a"), song("5", "b")]);
        assert_eq!(out.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["1", "5", "2", "3"]);
    }

    #[test]
    fn heard_songs_return_only_when_too_few() {
        let heard = HashSet::from(["1".to_string()]);
        let out = arrange(vec![song("1", "a"), song("2", "b")], vec![], &heard, &HashSet::new(), true);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].id, "2");
    }

    #[test]
    fn counts_stats_and_streak() {
        let now = 1_800_000_000_000;
        let plays: Vec<Play> = [(now - 86_400_000, "1"), (now - 1000, "1"), (now, "2")]
            .iter()
            .map(|(at, id)| Play { song: song(id, "a"), at: *at, ms: 60_000 })
            .collect();
        let s = stats(&plays, Some(7), now);
        assert_eq!((s.plays, s.distinct_songs, s.distinct_artists, s.total_ms), (3, 2, 1, 180_000));
        assert_eq!(s.songs[0].song.id, "1");
        assert!(s.streak >= 2);
    }
}
