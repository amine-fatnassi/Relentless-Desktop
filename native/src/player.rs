//! The queue: play order, a radio that keeps going, history and recovery from a refused link.
use crate::audio::{decoder, decoder_stream, Media, Remote, Reopen, Speakers, Track};
use crate::core::{Core, Radio};
use crate::models::{Item, Song};
use crate::store::{now_ms, Play};
use rodio::Source;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::Instant;

pub const REPEAT_ALL: i32 = 1;
pub const REPEAT_ONE: i32 = 2;

/// What the app does for the player: run work in the background and come back on the interface thread.
pub trait Host: 'static {
    fn parts(&mut self) -> (&mut Player, Arc<Core>);
    fn spawn<T: Send + 'static>(&mut self, work: impl std::future::Future<Output = T> + Send + 'static, then: impl FnOnce(&mut Self, T) + Send + 'static);
    fn runtime(&self) -> tokio::runtime::Handle;
    /// The song, queue or play state changed.
    fn player_changed(&mut self);
    fn notice(&mut self, message: String);
}

#[derive(Default)]
pub struct Player {
    /// Songs in the order they play; `original` is the order before shuffling.
    pub queue: Vec<Song>,
    original: Vec<Song>,
    pub index: usize,
    /// Songs play in a random order (the queue is shuffled; `original` keeps the real one).
    pub shuffled: bool,
    /// 0 off, `REPEAT_ALL` or `REPEAT_ONE`.
    pub repeat: i32,
    radio: Option<String>,
    extending: bool,
    /// Set by an own playlist when it plays: its id and entry ids, for "Remove from playlist".
    pub source: Option<(String, std::collections::HashMap<String, String>)>,
    pub speakers: Speakers,
    pub track: Option<Track>,
    pub loading: bool,
    pub paused: bool,
    pub volume: f32,
    load_id: u64,
    /// Changes only when a new queue starts; late radio answers are matched on it.
    queue_id: u64,
    retried: bool,
    /// The song the mouse rests on, which is made ready before it is clicked.
    hovered: Option<String>,
    /// The song already being got ready, so it is asked for once.
    prefetched: Option<String>,
    failed_at: u64,
    started_at: i64,
    /// Listening time from before a recovery.
    carried: u64,
    stuck: Option<(u64, Instant)>,
    /// Paused long enough that the sound device was let go.
    asleep: bool,
}

impl Player {
    pub fn song(&self) -> Option<&Song> {
        self.queue.get(self.index)
    }
    pub fn playing(&self) -> bool {
        !self.paused && (self.loading || self.track.is_some())
    }
    pub fn position_ms(&self) -> u64 {
        self.track.as_ref().map_or(self.failed_at, |t| t.shared.position_ms())
    }
    pub fn buffering(&self) -> bool {
        self.loading || self.track.as_ref().is_some_and(|t| !t.paused() && t.shared.buffering.load(SeqCst))
    }
    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        if let Some(t) = &self.track {
            t.set_volume(volume);
        }
    }
}

fn shuffle(list: &mut [Song]) {
    let mut seed = (now_ms() as u64) ^ 0x9E37_79B9_7F4A_7C15;
    for i in (1..list.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        list.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

/// Records what was heard of the song, if it counts.
pub fn flush(host: &mut impl Host) {
    let (p, core) = host.parts();
    if !p.asleep && p.track.is_none() {
        return;
    }
    let ms = p.carried + p.track.as_ref().map_or(0, |t| t.shared.listened_ms());
    if let Some(song) = p.song() {
        core.store.record(Play { song: song.clone(), at: p.started_at, ms: ms as i64 });
    }
    p.asleep = false;
}

/// Long paused: closes the sound device, which otherwise keeps working in silence. Play opens it again.
pub fn sleep(host: &mut impl Host) {
    let (p, _) = host.parts();
    let Some(track) = p.track.as_ref().filter(|t| t.paused()) else { return };
    p.failed_at = track.shared.position_ms();
    p.carried += track.shared.listened_ms();
    p.track = None;
    p.speakers.reset();
    p.asleep = true;
}

fn load(host: &mut impl Host, index: usize, at_ms: u64, autoplay: bool, retry: bool) {
    // A recovery is the same listen going on: recorded once, at the end of it.
    let listened = if retry { let p = host.parts().0; p.carried + p.track.as_ref().map_or(0, |t| t.shared.listened_ms()) } else { flush(host); 0 };
    let runtime = host.runtime();
    let (p, core) = host.parts();
    let Some(song) = p.queue.get(index).cloned() else { return };
    p.track = None;
    p.index = index;
    p.load_id += 1;
    p.loading = true;
    p.paused = !autoplay;
    // Waking is not a recovery: the one retry stays available.
    p.retried = retry && !p.asleep;
    p.asleep = false;
    p.failed_at = at_ms;
    p.stuck = None;
    let id = p.load_id;
    // Opening reads the network, so it happens on a blocking thread.
    let open = move || -> Result<_, String> {
        let media: Box<dyn Media> = if let Some(key) = song.id.strip_prefix("local:") {
            let path = core.local.path(key).ok_or("This file is gone")?;
            Box::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
        } else if let Some(path) = core.downloads.file(&song.id) {
            Box::new(std::fs::File::open(path).map_err(|e| e.to_string())?)
        } else {
            let (streams, id) = (core.streams.clone(), song.id.clone());
            let remote = Remote::open(streams.clone(), runtime.clone(), &id)?;
            if at_ms == 0 {
                // From the start, play at once; only a seek needs the file read through (and then the pieces are here).
                let reopen: Reopen = Box::new(move || decoder(Box::new(Remote::open(streams.clone(), runtime.clone(), &id)?)));
                return decoder_stream(Box::new(remote)).map(|d| (d, Some(reopen)));
            }
            Box::new(remote)
        };
        decoder(media).map(|d| (d, None))
    };
    host.spawn(
        async move { tokio::task::spawn_blocking(open).await.unwrap_or_else(|e| Err(e.to_string())) },
        move |host, opened| {
            let (p, core) = host.parts();
            if p.load_id != id {
                return;
            }
            p.loading = false;
            let volume = p.volume;
            let paused = p.paused;
            let opened = opened.inspect(|(source, _)| {
                // Some lists leave the length out; the file or the stream's link knows it.
                if let Some(song) = p.queue.get_mut(p.index) {
                    if song.duration_sec == 0 {
                        song.duration_sec = source.total_duration().map_or_else(|| core.streams.duration(&song.id), |d| d.as_secs() as u32);
                    }
                }
            });
            match opened.and_then(|(source, reopen)| p.speakers.start(source, reopen, at_ms, volume, paused)) {
                Ok(track) => {
                    p.track = Some(track);
                    p.carried = listened;
                    if !retry {
                        p.started_at = now_ms();
                    }
                }
                Err(e) => {
                    p.paused = true;
                    let title = p.song().map(|s| s.title.clone()).unwrap_or_default();
                    host.notice(format!("{title}: {e}"));
                }
            }
            host.player_changed();
        },
    );
    host.player_changed();
    extend_radio(host);
}

/// Plays `list` from `index`.
pub fn play(host: &mut impl Host, list: Vec<Song>, index: usize) {
    if list.is_empty() {
        return;
    }
    let index = index.min(list.len() - 1);
    let (p, _) = host.parts();
    p.original = list.clone();
    p.queue_id += 1;
    p.radio = None;
    p.source = None;
    p.queue = list;
    let mut start = index;
    if p.shuffled {
        let first = p.queue.remove(index);
        shuffle(&mut p.queue);
        p.queue.insert(0, first);
        start = 0;
    }
    load(host, start, 0, true, false);
}

pub fn shuffle_play(host: &mut impl Host, list: Vec<Song>) {
    if list.is_empty() {
        return;
    }
    let at = now_ms() as usize % list.len();
    host.parts().0.shuffled = true;
    play(host, list, at);
}

fn queue_ids(p: &Player) -> Vec<String> {
    p.queue.iter().map(|s| s.id.clone()).collect()
}

fn append(p: &mut Player, songs: Vec<Song>) {
    p.queue.extend(songs.iter().cloned());
    p.original.extend(songs);
}

/// Plays `song` at once, then fills the queue with songs like it.
pub fn play_radio(host: &mut impl Host, song: Song) {
    play(host, vec![song.clone()], 0);
    if song.id.starts_with("local:") {
        return;
    }
    let (p, core) = host.parts();
    let mine = p.queue_id;
    let request = Radio {
        video_id: Some(song.id.clone()),
        playlist_id: Some(format!("RDAMVM{}", song.id)),
        in_queue: queue_ids(p),
        seed: Some(song),
        ..Default::default()
    };
    host.spawn(async move { core.radio(request).await }, move |host, result| {
        let (p, _) = host.parts();
        if p.queue_id != mine {
            return;
        }
        match result {
            Ok(next) => {
                p.radio = next.continuation;
                append(p, next.songs);
                host.player_changed();
            }
            Err(e) => host.notice(e),
        }
    });
}

/// A mix or station card: its own queue from YouTube.
pub fn play_mix(host: &mut impl Host, mix: Item) {
    let (_, core) = host.parts();
    let request = Radio { video_id: mix.seed_video_id, playlist_id: Some(mix.id), params: mix.params, ..Default::default() };
    host.spawn(async move { core.radio(request).await }, |host, result| match result {
        Ok(next) => {
            play(host, next.songs, 0);
            host.parts().0.radio = next.continuation;
        }
        Err(e) => host.notice(e),
    });
}

fn extend_radio(host: &mut impl Host) {
    let (p, core) = host.parts();
    let Some(token) = p.radio.clone() else { return };
    if p.extending || p.queue.len().saturating_sub(p.index) > 3 {
        return;
    }
    p.extending = true;
    let request = Radio { continuation: Some(token.clone()), in_queue: queue_ids(p), ..Default::default() };
    host.spawn(async move { core.radio(request).await }, move |host, result| {
        let (p, _) = host.parts();
        p.extending = false;
        if p.radio.as_ref() != Some(&token) {
            return;
        }
        // On a failure the queue just ends; the next song change tries again.
        if let Ok(next) = result {
            p.radio = next.continuation;
            append(p, next.songs);
            host.player_changed();
        }
    });
}

pub fn add_to_queue(host: &mut impl Host, songs: Vec<Song>) {
    let (p, _) = host.parts();
    if p.queue.is_empty() {
        return play(host, songs, 0);
    }
    append(p, songs);
    host.player_changed();
}

pub fn play_next(host: &mut impl Host, songs: Vec<Song>) {
    let (p, _) = host.parts();
    if p.queue.is_empty() {
        return play(host, songs, 0);
    }
    let at = p.index + 1;
    p.original.extend(songs.iter().cloned());
    p.queue.splice(at..at, songs);
    host.player_changed();
}

pub fn remove_from_queue(host: &mut impl Host, index: usize) {
    let (p, _) = host.parts();
    if index == p.index || index >= p.queue.len() {
        return;
    }
    let gone = p.queue.remove(index);
    if let Some(at) = p.original.iter().position(|s| s.id == gone.id) {
        p.original.remove(at);
    }
    if index < p.index {
        p.index -= 1;
    }
    host.player_changed();
}

pub fn skip_to(host: &mut impl Host, index: usize) {
    load(host, index, 0, true, false);
}

pub fn next(host: &mut impl Host) {
    let (p, _) = host.parts();
    if p.index + 1 < p.queue.len() {
        let to = p.index + 1;
        load(host, to, 0, true, false);
    } else if p.repeat == REPEAT_ALL && !p.queue.is_empty() {
        load(host, 0, 0, true, false);
    }
}

pub fn previous(host: &mut impl Host) {
    let (p, _) = host.parts();
    if p.position_ms() > 3000 || p.index == 0 {
        seek(host, 0);
    } else {
        let to = p.index - 1;
        load(host, to, 0, true, false);
    }
}

pub fn set_playing(host: &mut impl Host, play: bool) {
    let (p, _) = host.parts();
    if p.queue.is_empty() {
        return;
    }
    p.paused = !play;
    match &p.track {
        Some(t) if !t.shared.ended.load(SeqCst) => {
            if play {
                t.play()
            } else {
                t.pause()
            }
        }
        _ if play && !p.loading => {
            let (index, at) = (p.index, if p.track.is_some() { 0 } else { p.failed_at });
            let resume = p.asleep;
            return load(host, index, at, true, resume);
        }
        _ => {}
    }
    host.player_changed();
}

pub fn toggle(host: &mut impl Host) {
    let playing = host.parts().0.playing();
    set_playing(host, !playing);
}

pub fn seek(host: &mut impl Host, ms: u64) {
    let (p, _) = host.parts();
    let length = p.song().map_or(0, |s| s.duration_sec as u64 * 1000);
    let ms = if length > 1500 { ms.min(length - 1500) } else { ms };
    match &p.track {
        Some(t) => t.seek(ms),
        None => p.failed_at = ms,
    }
    p.stuck = None;
    host.player_changed();
}

/// Shuffle on or off, keeping the song that plays.
pub fn toggle_shuffle(host: &mut impl Host) {
    let (p, _) = host.parts();
    p.shuffled = !p.shuffled;
    let current = p.song().map(|s| s.id.clone());
    if let Some(id) = current {
        if p.shuffled {
            let first = p.queue.remove(p.index);
            shuffle(&mut p.queue);
            p.queue.insert(0, first);
            p.index = 0;
        } else {
            p.queue = p.original.clone();
            p.index = p.queue.iter().position(|s| s.id == id).unwrap_or(0);
        }
    }
    p.prefetched = None;
    host.player_changed();
}

/// Repeat off, all, one, and round again.
pub fn cycle_repeat(host: &mut impl Host) {
    let (p, _) = host.parts();
    p.repeat = (p.repeat + 1) % 3;
    host.player_changed();
}

/// The mouse has been over a song for a moment: get its link and first piece now, so the click that may follow
/// starts it at once.
pub fn warm(host: &mut impl Host, song: &Song) {
    let (p, core) = host.parts();
    if song.id.starts_with("local:") || core.downloads.file(&song.id).is_some() || core.store.settings().data_saver {
        return;
    }
    p.hovered = Some(song.id.clone());
    let id = song.id.clone();
    host.spawn(
        async { tokio::time::sleep(std::time::Duration::from_millis(250)).await },
        move |host, _| {
            let runtime = host.runtime();
            let (p, core) = host.parts();
            if p.hovered.as_deref() == Some(id.as_str()) {
                runtime.spawn(async move {
                    let _ = core.streams.chunk(&id, 0).await;
                });
            }
        },
    );
}

/// Gets the next song's link and first pieces while the current one plays, so moving on is instant.
fn prefetch_next(host: &mut impl Host) {
    let runtime = host.runtime();
    let (p, core) = host.parts();
    let next = if p.repeat == REPEAT_ONE {
        return;
    } else if p.index + 1 < p.queue.len() {
        p.index + 1
    } else if p.repeat == REPEAT_ALL {
        0
    } else {
        return;
    };
    let Some(song) = p.queue.get(next) else { return };
    if p.prefetched.as_deref() == Some(song.id.as_str()) || song.id.starts_with("local:") || core.downloads.file(&song.id).is_some() {
        return;
    }
    p.prefetched = Some(song.id.clone());
    let id = song.id.clone();
    runtime.spawn(async move { core.streams.prefetch(&id).await });
}

/// Called a few times a second: moves on when a song ends, and recovers one that stopped early.
pub fn tick(host: &mut impl Host) {
    let (p, _) = host.parts();
    if p.track.as_ref().is_some_and(|t| t.shared.position_ms() > 4000) {
        prefetch_next(host);
    }
    let (p, _) = host.parts();
    let Some(track) = &p.track else { return };
    let position = track.shared.position_ms();
    let length = p.song().map_or(0, |s| s.duration_sec as u64 * 1000);
    if track.shared.ended.load(SeqCst) {
        // Ending well before its length means the stream broke off: once, fetch a fresh link and carry on.
        let early = length > 0 && position + 8000 < length;
        if early && !p.retried {
            let index = p.index;
            return load(host, index, position, true, true);
        }
        if p.repeat == REPEAT_ONE {
            let index = p.index;
            return load(host, index, 0, true, false);
        }
        if p.index + 1 < p.queue.len() || p.repeat == REPEAT_ALL {
            return next(host);
        }
        flush(host);
        let (p, _) = host.parts();
        p.track = None;
        p.paused = true;
        p.failed_at = 0;
        return host.player_changed();
    }
    // Sound not moving while it should: the sound device may have gone (headphones unplugged). Open it again.
    if !track.paused() && !track.shared.buffering.load(SeqCst) {
        match p.stuck {
            Some((at, since)) if at == position => {
                if since.elapsed().as_secs() >= 3 && !p.retried {
                    p.speakers.reset();
                    let index = p.index;
                    load(host, index, position, true, true);
                }
            }
            _ => p.stuck = Some((position, Instant::now())),
        }
    } else {
        p.stuck = None;
    }
}
