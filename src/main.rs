#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(deprecated)]

mod anim;
mod app;
mod auth;
mod backend;
mod bezel;
mod bidi;
mod chat;
mod download;
mod downloads;
mod emotes;
mod frame;
mod hls;
#[allow(dead_code)]
mod icon;
mod images;
mod irc;
mod look;
mod media;
mod player;
mod popout;
mod raster;
mod store;
mod sys;
mod theme;
mod tools;
mod tw;
mod views;
mod watch;

fn main() {
    if std::env::var_os("UI_TEST_POS").is_none() && !sys::claim_main_instance() {
        return; // already open; it was brought to the front
    }
    let (rgba, width, height) = (icon::smooth(64), 64, 64);
    let viewport = egui::ViewportBuilder::default()
        .with_title(sys::TITLE)
        .with_app_id("twitch-rs")
        .with_inner_size([1400.0, 860.0])
        .with_min_inner_size([760.0, 500.0])
        // shown where it was last time, once it's been put there
        .with_visible(std::env::var_os("UI_TEST_POS").is_some() || !frame::has_saved_placement())
        .with_icon(egui::IconData { rgba, width, height });
    if let Err(e) = backend::run(viewport, app::App::new) {
        eprintln!("{e}");
    }
}
