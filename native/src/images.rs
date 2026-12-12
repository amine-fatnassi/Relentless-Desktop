//! Cover art: fetched and shrunk to the size shown, off the interface thread, kept in a small cache.
use crate::core::Core;
use image::imageops::FilterType;
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

/// Decoded pixels kept in memory at most.
const LIMIT: usize = 24 << 20;

/// YouTube's thumbnail links name their size; ask for the one needed.
pub fn sized(url: &str, size: u32) -> String {
    match url.rfind("=w") {
        Some(i) if url[i + 2..].starts_with(|c: char| c.is_ascii_digit()) => format!("{}=w{size}-h{size}-l90-rj", &url[..i]),
        _ => url.to_string(),
    }
}

struct Entry {
    image: Image,
    bytes: usize,
    used: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<(String, u32), Entry>,
    bytes: usize,
    clock: u64,
    scale: f32,
    core: Option<(Arc<Core>, tokio::runtime::Handle)>,
    /// Told (on the interface thread) when new covers are ready.
    arrived: Option<std::rc::Rc<dyn Fn()>>,
}

thread_local!(static CACHE: RefCell<Cache> = RefCell::default());

pub fn init(core: Arc<Core>, runtime: tokio::runtime::Handle, arrived: impl Fn() + 'static) {
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.core = Some((core, runtime));
        c.arrived = Some(std::rc::Rc::new(arrived));
        c.scale = 1.0;
    });
}

pub fn set_scale(scale: f32) {
    CACHE.with(|c| c.borrow_mut().scale = scale);
}

/// The cover if it's here; otherwise an empty image now, and a fetch whose end is announced.
pub fn get(key: &str, size: u32) -> Image {
    if key.is_empty() {
        return Image::default();
    }
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        c.clock += 1;
        let clock = c.clock;
        let px = (size as f32 * c.scale).round() as u32;
        let at = (key.to_string(), px);
        if let Some(e) = c.entries.get_mut(&at) {
            e.used = clock;
            return e.image.clone();
        }
        c.entries.insert(at.clone(), Entry { image: Image::default(), bytes: 0, used: clock });
        if let Some((core, runtime)) = c.core.clone() {
            runtime.spawn(async move {
                let pixels = load(&core, &at.0, at.1).await;
                let _ = slint::invoke_from_event_loop(move || store(at, pixels));
            });
        }
        Image::default()
    })
}

async fn load(core: &Arc<Core>, key: &str, px: u32) -> Option<SharedPixelBuffer<Rgb8Pixel>> {
    let bytes = if let Some(local) = key.strip_prefix("art:") {
        core.local.art(local)?.0
    } else if let Some(path) = key.strip_prefix("file:") {
        std::fs::read(path).ok()?
    } else {
        let res = core.http.get(sized(key, px)).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        res.bytes().await.ok()?.to_vec()
    };
    // YouTube's 4:3 video stills have the 16:9 picture between two black bars.
    let barred = key.contains("i.ytimg.com") && (key.contains("/hqdefault") || key.contains("/sddefault"));
    tokio::task::spawn_blocking(move || {
        let mut picture = image::load_from_memory(&bytes).ok()?;
        if barred {
            picture = picture.crop_imm(0, picture.height() / 8, picture.width(), picture.height() * 3 / 4);
        }
        let picture = picture.resize_to_fill(px, px, FilterType::Triangle).into_rgb8();
        Some(SharedPixelBuffer::<Rgb8Pixel>::clone_from_slice(picture.as_raw(), px, px))
    })
    .await
    .ok()?
}

fn store(at: (String, u32), pixels: Option<SharedPixelBuffer<Rgb8Pixel>>) {
    let arrived = CACHE.with(|c| {
        let mut c = c.borrow_mut();
        let pixels = pixels?;
        let bytes = (pixels.width() * pixels.height() * 3) as usize;
        let entry = c.entries.get_mut(&at)?;
        entry.image = Image::from_rgb8(pixels);
        entry.bytes = bytes;
        c.bytes += bytes;
        while c.bytes > LIMIT {
            let oldest = c.entries.iter().filter(|e| e.1.bytes > 0).min_by_key(|e| e.1.used).map(|e| e.0.clone())?;
            c.bytes -= c.entries.remove(&oldest).map_or(0, |e| e.bytes);
        }
        c.arrived.clone()
    });
    if let Some(arrived) = arrived {
        arrived();
    }
}
