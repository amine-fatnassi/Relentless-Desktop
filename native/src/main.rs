//! Relentless for Windows: a native YouTube Music player.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod actions;
mod app;
mod audio;
mod core;
mod downloads;
mod images;
mod innertube;
mod json;
mod local;
mod lyrics;
mod models;
mod pages;
mod parser;
mod platform;
mod player;
mod radio;
mod signin;
mod store;
mod stream;
mod ytm;

fn main() {
    if std::env::args().any(|a| a == "--sign-in") {
        signin::run();
    }
    if let Err(e) = app::start() {
        eprintln!("Relentless couldn't start: {e}");
        std::process::exit(1);
    }
}
