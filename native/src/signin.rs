//! Google's own sign-in page in a small window. It runs as a separate, short-lived process
//! (`relentless --sign-in`), so the player itself never loads a browser engine. The app never sees the
//! password: once YouTube's session cookies exist, they go back to the player and this process ends.
use crate::innertube::ORIGIN;
use crate::store::Account;
use std::io::Write;
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::window::{Icon, WindowBuilder};
use wry::{WebContext, WebViewBuilder};

const START: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";

pub fn profile() -> std::path::PathBuf {
    crate::core::data_dir().join("signin")
}

/// Runs the window; on success prints the cookie to the pipe the player reads.
pub fn run() -> ! {
    let events = EventLoop::new();
    let icon = image::load_from_memory(include_bytes!("../assets/32x32.png")).ok().and_then(|i| {
        let picture = i.into_rgba8();
        let (w, h) = picture.dimensions();
        Icon::from_rgba(picture.into_raw(), w, h).ok()
    });
    let mut builder = WindowBuilder::new();
    if let Some(((x, y), _)) = crate::platform::centered(520.0, 720.0) {
        builder = builder.with_position(tao::dpi::PhysicalPosition::new(x, y));
    }
    let window = builder
        .with_window_icon(icon)
        .with_title("Sign in to YouTube")
        .with_inner_size(LogicalSize::new(520.0, 720.0))
        .build(&events)
        .expect("sign-in window");
    let mut context = WebContext::new(Some(profile()));
    let view = WebViewBuilder::new_with_web_context(&mut context).with_url(START).build(&window);
    let Ok(view) = view else {
        eprintln!("Sign-in needs Microsoft's WebView2, which isn't installed on this PC");
        std::process::exit(2);
    };
    events.run(move |event, _, flow| {
        *flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(800));
        let _ = &window;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::NewEvents(tao::event::StartCause::ResumeTimeReached { .. }) => {
                let on_music = view.url().is_ok_and(|u| u.starts_with(&format!("{ORIGIN}/")));
                let Ok(cookies) = view.cookies_for_url(ORIGIN) else { return };
                let cookie = cookies.iter().map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; ");
                if on_music && (Account { cookie: cookie.clone(), ..Default::default() }).signed_in() {
                    let mut out = std::io::stdout();
                    let _ = writeln!(out, "{cookie}");
                    let _ = out.flush();
                    *flow = ControlFlow::Exit;
                }
            }
            _ => {}
        }
    })
}

/// Shows the sign-in window and waits for it: the cookie, or None when it was just closed.
pub async fn ask() -> Result<Option<String>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = tokio::process::Command::new(exe)
        .arg("--sign-in")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.code() == Some(2) {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let cookie = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok((Account { cookie: cookie.clone(), ..Default::default() }).signed_in().then_some(cookie))
}
