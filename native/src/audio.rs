//! Plays one song: a thread decodes it into a small buffer, the sound card takes from the buffer. Network waits never
//! happen on the sound card's thread; while the buffer is empty it plays silence.
use crate::stream::{Streams, CHUNK};
use rodio::{ChannelCount, Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, SampleRate, Source};
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A YouTube stream as a file: read in 1 MB pieces, the next one fetched ahead.
pub struct Remote {
    streams: Arc<Streams>,
    runtime: tokio::runtime::Handle,
    id: String,
    len: u64,
    position: u64,
    piece: (u64, Vec<u8>),
    /// The first bytes, which are there before the first piece is.
    head: Vec<u8>,
}

impl Remote {
    /// Blocking: fetches the start of the song, which also tells the length. The rest follows in the background.
    pub fn open(streams: Arc<Streams>, runtime: tokio::runtime::Handle, id: &str) -> Result<Remote, String> {
        let (head, len, _) = runtime.block_on(streams.head(id)).map_err(|e| e.message)?;
        {
            let _inside = runtime.enter();
            drop(streams.fetch_ahead(id, len, 0));
        }
        Ok(Remote { streams, runtime, id: id.into(), len, position: 0, piece: (u64::MAX, Vec::new()), head })
    }

    fn load(&mut self, index: u64) -> std::io::Result<()> {
        if self.piece.0 != index {
            let (bytes, len, _) = self.runtime.block_on(self.streams.chunk(&self.id, index)).map_err(|e| std::io::Error::other(e.message))?;
            if len != self.len {
                return Err(std::io::Error::other("The song changed on the server"));
            }
            self.piece = (index, bytes);
        }
        if (index + 1) * CHUNK < self.len {
            let (streams, id) = (self.streams.clone(), self.id.clone());
            self.runtime.spawn(async move {
                let _ = streams.chunk(&id, index + 1).await;
            });
        }
        Ok(())
    }
}

impl Read for Remote {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.position >= self.len {
            return Ok(0);
        }
        if (self.position as usize) < self.head.len() {
            let from = self.position as usize;
            let n = out.len().min(self.head.len() - from);
            out[..n].copy_from_slice(&self.head[from..from + n]);
            self.position += n as u64;
            return Ok(n);
        }
        let index = self.position / CHUNK;
        if self.piece.0 != index {
            self.load(index)?;
        }
        let from = (self.position - index * CHUNK) as usize;
        let n = out.len().min(self.piece.1.len().saturating_sub(from));
        out[..n].copy_from_slice(&self.piece.1[from..from + n]);
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for Remote {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => self.len as i64 + d,
            SeekFrom::Current(d) => self.position as i64 + d,
        };
        self.position = target.max(0) as u64;
        Ok(self.position)
    }
}

pub trait Media: Read + Seek + Send + Sync {
    fn size(&mut self) -> u64;
}

impl Media for Remote {
    fn size(&mut self) -> u64 {
        self.len
    }
}

impl Media for std::fs::File {
    fn size(&mut self) -> u64 {
        self.metadata().map_or(0, |m| m.len())
    }
}

pub fn decoder(mut media: Box<dyn Media>) -> Result<Decoder<Box<dyn Media>>, String> {
    let len = media.size();
    Decoder::builder().with_data(media).with_byte_len(len).with_seekable(true).build().map_err(|e| e.to_string())
}

/// Plays from the start without reading the whole file first (a seekable stream is scanned end to end before the
/// first sound). It can't seek: see `Reopen`.
pub fn decoder_stream(media: Box<dyn Media>) -> Result<Decoder<Box<dyn Media>>, String> {
    Decoder::builder().with_data(media).with_seekable(false).build().map_err(|e| e.to_string())
}

/// Opens the same song again so it can seek.
pub type Reopen = Box<dyn Fn() -> Result<Decoder<Box<dyn Media>>, String> + Send>;

/// What the app reads about the song playing.
#[derive(Default)]
pub struct Shared {
    /// Where playback was last started from (the beginning, or a seek), and the samples heard since.
    base_ms: AtomicU64,
    heard: AtomicU64,
    /// All samples heard, for listening history.
    total: AtomicU64,
    rate: AtomicU64,
    generation: AtomicU64,
    pub buffering: AtomicBool,
    pub ended: AtomicBool,
    pub error: Mutex<Option<String>>,
}

impl Shared {
    fn ms(&self, samples: &AtomicU64) -> u64 {
        samples.load(SeqCst) * 1000 / self.rate.load(SeqCst).max(1)
    }
    pub fn position_ms(&self) -> u64 {
        self.base_ms.load(SeqCst) + self.ms(&self.heard)
    }
    pub fn listened_ms(&self) -> u64 {
        self.ms(&self.total)
    }
}

enum Block {
    Samples(u64, Vec<f32>),
    End(u64),
}

struct Output {
    blocks: Receiver<Block>,
    current: std::vec::IntoIter<f32>,
    shared: Arc<Shared>,
    channels: ChannelCount,
    rate: SampleRate,
    /// Silence still owed, so a gap never splits a frame between channels.
    silence: u16,
}

impl Iterator for Output {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.silence > 0 {
            self.silence -= 1;
            return Some(0.0);
        }
        loop {
            if let Some(s) = self.current.next() {
                self.shared.heard.fetch_add(1, SeqCst);
                self.shared.total.fetch_add(1, SeqCst);
                return Some(s);
            }
            let generation = self.shared.generation.load(SeqCst);
            match self.blocks.try_recv() {
                Ok(Block::Samples(g, samples)) if g == generation => {
                    self.shared.buffering.store(false, SeqCst);
                    self.current = samples.into_iter();
                }
                Ok(Block::End(g)) if g == generation => {
                    self.shared.ended.store(true, SeqCst);
                    return None;
                }
                Ok(_) => {} // from before a seek
                Err(TryRecvError::Empty) => {
                    self.shared.buffering.store(true, SeqCst);
                    self.silence = self.channels.get() - 1;
                    return Some(0.0);
                }
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }
}

impl Source for Output {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

fn decode(mut source: Decoder<Box<dyn Media>>, mut reopen: Option<Reopen>, blocks: SyncSender<Block>, seeks: Receiver<Duration>, shared: Arc<Shared>) {
    let mut generation = 0;
    let mut waiting: Option<Block> = None;
    let mut done = false;
    loop {
        let seek = if done {
            // Played to the end: only a seek brings it back.
            match seeks.recv_timeout(Duration::from_secs(3600)) {
                Ok(to) => Some(to),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            match seeks.try_recv() {
                Ok(to) => Some(to),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        };
        if let Some(mut to) = seek {
            while let Ok(newer) = seeks.try_recv() {
                to = newer;
            }
            generation = shared.generation.load(SeqCst);
            // The first seek in a song that started without the index opens it again, this time seekable.
            if let Some(open) = reopen.take() {
                match open() {
                    Ok(again) => source = again,
                    Err(e) => *shared.error.lock().unwrap() = Some(format!("Couldn't seek: {e}")),
                }
            }
            if let Err(e) = source.try_seek(to) {
                *shared.error.lock().unwrap() = Some(format!("Couldn't seek: {e}"));
            }
            waiting = None;
            done = false;
        }
        if done {
            continue;
        }
        let block = waiting.take().unwrap_or_else(|| {
            let samples: Vec<f32> = source.by_ref().take(4096).collect();
            if samples.is_empty() { Block::End(generation) } else { Block::Samples(generation, samples) }
        });
        let end = matches!(block, Block::End(_));
        match blocks.try_send(block) {
            Ok(()) => done = end,
            Err(TrySendError::Full(block)) => {
                waiting = Some(block);
                std::thread::sleep(Duration::from_millis(60));
            }
            Err(TrySendError::Disconnected(_)) => return,
        }
    }
}

/// The song being played; dropping it stops the sound.
pub struct Track {
    player: Player,
    seeks: Sender<Duration>,
    pub shared: Arc<Shared>,
}

impl Track {
    pub fn pause(&self) {
        self.player.pause();
    }
    pub fn play(&self) {
        self.player.play();
    }
    pub fn paused(&self) -> bool {
        self.player.is_paused()
    }
    pub fn set_volume(&self, volume: f32) {
        // Loudness is heard on a curve: this makes the slider feel even.
        self.player.set_volume(volume.clamp(0.0, 1.0).powi(2));
    }
    pub fn seek(&self, to_ms: u64) {
        self.shared.base_ms.store(to_ms, SeqCst);
        self.shared.heard.store(0, SeqCst);
        self.shared.generation.fetch_add(1, SeqCst);
        self.shared.ended.store(false, SeqCst);
        let _ = self.seeks.send(Duration::from_millis(to_ms));
    }
}

pub struct Speakers {
    device: Option<MixerDeviceSink>,
}

impl Default for Speakers {
    fn default() -> Self {
        Speakers { device: None }
    }
}

impl Speakers {
    /// Starts a decoded song from `at_ms`. The sound device is opened on first use.
    pub fn start(&mut self, mut source: Decoder<Box<dyn Media>>, reopen: Option<Reopen>, at_ms: u64, volume: f32, paused: bool) -> Result<Track, String> {
        if self.device.is_none() {
            let mut device = DeviceSinkBuilder::open_default_sink().map_err(|e| format!("No sound device: {e}"))?;
            device.log_on_drop(false);
            self.device = Some(device);
        }
        let shared = Arc::new(Shared::default());
        let (channels, rate) = (source.channels(), source.sample_rate());
        shared.rate.store(rate.get() as u64 * channels.get() as u64, SeqCst);
        if at_ms > 0 && source.try_seek(Duration::from_millis(at_ms)).is_ok() {
            shared.base_ms.store(at_ms, SeqCst);
        }
        let (blocks_in, blocks) = sync_channel(48);
        let (seeks, seeks_out) = channel();
        let theirs = shared.clone();
        std::thread::Builder::new()
            .name("decode".into())
            .spawn(move || decode(source, reopen, blocks_in, seeks_out, theirs))
            .map_err(|e| e.to_string())?;
        let player = Player::connect_new(self.device.as_ref().expect("opened above").mixer());
        let track = Track { player, seeks, shared: shared.clone() };
        track.set_volume(volume);
        if paused {
            track.pause();
        }
        track.player.append(Output { blocks, current: Vec::new().into_iter(), shared, channels, rate, silence: 0 });
        Ok(track)
    }

    /// Lets the next song open the device again (after headphones are unplugged, say).
    pub fn reset(&mut self) {
        self.device = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::innertube::InnerTube;
    use crate::store::Store;

    /// Click to first sound, for songs not played before and for one fetched ahead.
    #[test]
    #[ignore]
    fn start_time_cold_and_prefetched() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join("relentless-timing");
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(Store::open(dir.clone()));
        let api = Arc::new(InnerTube::new(reqwest::Client::new(), store.clone()));
        let streams = Arc::new(Streams::new(api, store, std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bin")));
        let start = |id: &str| {
            let t = std::time::Instant::now();
            let mut source = decoder(Box::new(Remote::open(streams.clone(), runtime.handle().clone(), id).unwrap())).unwrap();
            let _first: Vec<f32> = source.by_ref().take(4096).collect();
            t.elapsed()
        };
        let t = std::time::Instant::now();
        let _ = runtime.block_on(streams.resolve("60ItHLz5WEA"));
        println!("link lookup alone (60ItHLz5WEA): {:?}", t.elapsed());
        let stream = |id: &str| {
            let t = std::time::Instant::now();
            let mut source = decoder_stream(Box::new(Remote::open(streams.clone(), runtime.handle().clone(), id).unwrap())).unwrap();
            let first: Vec<f32> = source.by_ref().take(4096).collect();
            assert_eq!(first.len(), 4096);
            t.elapsed()
        };
        for id in ["fJ9rUzIMcZQ", "hTWKbfoikeg", "dQw4w9WgXcQ"] {
            let t = std::time::Instant::now();
            let r = runtime.block_on(streams.resolve(id)).unwrap();
            let a = t.elapsed();
            runtime.block_on(streams.head(id)).unwrap();
            let b = t.elapsed();
            let mut source = decoder_stream(Box::new(Remote::open(streams.clone(), runtime.handle().clone(), id).unwrap())).unwrap();
            let _: Vec<f32> = source.by_ref().take(4096).collect();
            println!("BREAKDOWN {id} itag {}: link {a:?}, +head {:?}, +decode {:?}", r.itag, b - a, t.elapsed() - b);
        }
        println!("STREAM cold  gGdGFtwCNBE: {:?}", stream("gGdGFtwCNBE"));
        println!("STREAM cold  LsoLEjrDogU: {:?}", stream("LsoLEjrDogU"));
        println!("cold  dQw4w9WgXcQ: {:?}", start("dQw4w9WgXcQ"));
        println!("cold  9bZkp7q19f0: {:?}", start("9bZkp7q19f0"));
        let t = std::time::Instant::now();
        runtime.block_on(streams.prefetch("kJQP7kiw5Fk"));
        println!("prefetch of kJQP7kiw5Fk took {:?} (in the background)", t.elapsed());
        println!("after prefetch kJQP7kiw5Fk: {:?}", start("kJQP7kiw5Fk"));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Needs the network: `cargo test -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn youtube_audio_decodes_and_seeks() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        for saver in [false, true] {
            let dir = std::env::temp_dir().join(format!("relentless-audio-{saver}"));
            let _ = std::fs::remove_dir_all(&dir);
            let store = Arc::new(Store::open(dir.clone()));
            store.update(|d| d.settings.data_saver = saver);
            let api = Arc::new(InnerTube::new(reqwest::Client::new(), store.clone()));
            let streams = Arc::new(Streams::new(api, store.clone(), std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("bin")));
            let remote = Remote::open(streams, runtime.handle().clone(), "dQw4w9WgXcQ").unwrap();
            let mut source = decoder(Box::new(remote)).unwrap();
            let (rate, channels) = (source.sample_rate().get(), source.channels().get());
            let second = (rate * channels as u32) as usize;
            assert_eq!(source.by_ref().take(second * 3).count(), second * 3);
            source.try_seek(Duration::from_secs(150)).unwrap();
            let after: Vec<f32> = source.by_ref().take(second).collect();
            let loud = after.iter().fold(0f32, |m, s| m.max(s.abs()));
            let rest = source.count() / second;
            println!("itag {:?}: {rate} Hz x{channels}, peak after seek {loud:.2}, {rest} s left after 151 s", store.data().itags.get("dQw4w9WgXcQ"));
            assert!(loud > 0.05 && (55..=68).contains(&rest));
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}
