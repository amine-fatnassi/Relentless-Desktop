//! What Windows provides: one running copy, the tray, media keys, known folders and the system theme.
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::time::Duration;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, RECT, WAIT_OBJECT_0};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, SystemParametersInfoW, ASFW_ANY, SPI_GETWORKAREA};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Where a window of this size sits in the middle of the screen (inside the taskbar), in physical pixels.
/// Also returns the size, made smaller when the screen is.
pub fn centered(width: f64, height: f64) -> Option<((i32, i32), (u32, u32))> {
    let mut area = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: SPI_GETWORKAREA writes one RECT, which is what it's given.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut area as *mut RECT).cast(), 0) };
    // SAFETY: takes nothing and only reads the system setting.
    let scale = unsafe { GetDpiForSystem() } as f64 / 96.0;
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if ok == 0 || w <= 0 || h <= 0 {
        return None;
    }
    let size = (((width * scale) as i32).min(w * 94 / 100), ((height * scale) as i32).min(h * 94 / 100));
    Some(((area.left + (w - size.0) / 2, area.top + (h - size.1) / 2), (size.0 as u32, size.1 as u32)))
}

/// Puts the main window in the middle before it's first shown.
pub fn center(ui: &crate::App) {
    use slint::{ComponentHandle, PhysicalPosition, PhysicalSize};
    if let Some(((x, y), (w, h))) = centered(1440.0, 860.0) {
        ui.window().set_size(PhysicalSize::new(w, h));
        ui.window().set_position(PhysicalPosition::new(x, y));
    }
}

/// False when the app is already running: that copy is told to show itself. Otherwise `show` runs
/// whenever a later copy asks.
pub fn single_instance(name: &str, show: impl Fn() + Send + 'static) -> bool {
    let name = wide(&format!("Local\\{name}"));
    // SAFETY: the name is a valid NUL-terminated string; the handle lives as long as the process.
    let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
    if event.is_null() {
        return true;
    }
    // SAFETY: reads the thread's last error right after the call it belongs to.
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // SAFETY: lets the running copy take the foreground, then signals it.
        unsafe {
            AllowSetForegroundWindow(ASFW_ANY);
            SetEvent(event);
        }
        return false;
    }
    let event = event as usize;
    // SAFETY: the event handle stays open for the life of the process.
    std::thread::spawn(move || while unsafe { WaitForSingleObject(event as _, INFINITE) } == WAIT_OBJECT_0 {
        show();
    });
    true
}

#[derive(Clone, Copy)]
pub enum Command {
    Show,
    Toggle,
    Play,
    Pause,
    Next,
    Previous,
    Quit,
    SeekTo(u64),
    SeekBy(i64),
}

pub fn tray(send: impl Fn(Command) + Send + Sync + Clone + 'static) -> Option<TrayIcon> {
    let menu = Menu::new();
    for (id, text) in [("show", "Open Relentless"), ("toggle", "Play / Pause"), ("next", "Next"), ("quit", "Quit")] {
        menu.append(&MenuItem::with_id(id, text, true, None)).ok()?;
    }
    let picture = image::load_from_memory(include_bytes!("../assets/32x32.png")).ok()?.into_rgba8();
    let (w, h) = picture.dimensions();
    let menu_send = send.clone();
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
        menu_send(match e.id.0.as_str() {
            "show" => Command::Show,
            "toggle" => Command::Toggle,
            "next" => Command::Next,
            _ => Command::Quit,
        })
    })));
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
            send(Command::Show);
        }
    }));
    TrayIconBuilder::new()
        .with_icon(Icon::from_rgba(picture.into_raw(), w, h).ok()?)
        .with_tooltip("Relentless")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
        .ok()
}

/// The keyboard's media keys and Windows' own "now playing" panel.
pub struct Media(MediaControls);

impl Media {
    pub fn new(hwnd: isize, send: impl Fn(Command) + Send + 'static) -> Option<Media> {
        let config = PlatformConfig { display_name: "Relentless", dbus_name: "relentless", hwnd: Some(hwnd as *mut _) };
        let mut controls = MediaControls::new(config).ok()?;
        controls
            .attach(move |event| {
                let command = match event {
                    MediaControlEvent::Play => Command::Play,
                    MediaControlEvent::Pause | MediaControlEvent::Stop => Command::Pause,
                    MediaControlEvent::Toggle => Command::Toggle,
                    MediaControlEvent::Next => Command::Next,
                    MediaControlEvent::Previous => Command::Previous,
                    MediaControlEvent::SetPosition(MediaPosition(at)) => Command::SeekTo(at.as_millis() as u64),
                    MediaControlEvent::SeekBy(direction, by) => Command::SeekBy(match direction {
                        souvlaki::SeekDirection::Forward => by.as_millis() as i64,
                        souvlaki::SeekDirection::Backward => -(by.as_millis() as i64),
                    }),
                    _ => return,
                };
                send(command);
            })
            .ok()?;
        Some(Media(controls))
    }

    pub fn song(&mut self, title: &str, artist: &str, album: &str, cover: Option<&str>, seconds: u32) {
        let _ = self.0.set_metadata(MediaMetadata {
            title: Some(title),
            artist: Some(artist),
            album: Some(album),
            cover_url: cover,
            duration: Some(Duration::from_secs(seconds as u64)),
        });
    }

    pub fn state(&mut self, playing: bool, position_ms: u64) {
        let progress = Some(MediaPosition(Duration::from_millis(position_ms)));
        let _ = self.0.set_playback(if playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } });
    }
}

/// The user's Music folder.
pub fn music_folder() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Music, SHGetKnownFolderPath};
    let mut path: *mut u16 = std::ptr::null_mut();
    // SAFETY: on success the API gives a NUL-terminated string that is freed below, as it asks.
    unsafe {
        let ok = SHGetKnownFolderPath(&FOLDERID_Music, 0, std::ptr::null_mut(), &mut path) >= 0;
        let found = ok.then(|| {
            let mut len = 0;
            while *path.add(len) != 0 {
                len += 1;
            }
            std::path::PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, len)))
        });
        CoTaskMemFree(path as _);
        found
    }
}

pub fn online() -> bool {
    let mut flags = 0;
    // SAFETY: writes one integer of flags.
    unsafe { windows_sys::Win32::Networking::WinInet::InternetGetConnectedState(&mut flags, 0) != 0 }
}

/// Opens a web page in the default browser.
pub fn open_url(url: &str) {
    if url.starts_with("https://") {
        let _ = std::process::Command::new("explorer").arg(url).spawn();
    }
}
