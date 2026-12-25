//! Everything the app keeps on disk, in `%APPDATA%\twitch-rs`: settings, the channels you
//! follow here, and where you were in recordings.

use crate::tw::{Category, User};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

fn dir(var: &str, sub: &[&str]) -> PathBuf {
    let mut d = std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    d.extend(sub);
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn data_dir() -> PathBuf {
    dir("APPDATA", &["twitch-rs"])
}

pub fn cache_dir() -> PathBuf {
    dir("LOCALAPPDATA", &["twitch-rs", "cache"])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePref {
    #[default]
    Dark,
    Light,
    System,
}

/// When emotes move.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Animate {
    #[default]
    Always,
    Hover,
    Never,
}

/// What happens to messages moderators delete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Deleted {
    #[default]
    Dim,
    Strike,
    Hide,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // look
    pub theme: ThemePref,
    pub ambient: bool,
    pub always_on_top: bool,
    pub sidebar_open: bool,
    pub nav_order: Vec<String>,
    // player
    /// 0: best, 1: audio only, else the tallest picture wanted
    pub quality: u32,
    pub low_latency: bool,
    pub hwdec: bool,
    pub volume: f64,
    pub wheel_volume: bool,
    /// how fast recordings and downloads play
    pub speed: f64,
    pub miniplayer: bool,
    pub theater: bool,
    pub popout_rect: Option<[i32; 4]>,
    /// where downloads go; empty: the Downloads folder
    pub download_dir: String,
    // uBlock Origin
    pub block_ads: bool,
    pub ads_blocked: u64,
    pub hidden_channels: Vec<String>,
    pub hidden_categories: Vec<String>,
    pub hide_reruns: bool,
    /// the language of the channels on category and tag pages (Twitch's code; empty: any)
    pub stream_lang: String,
    // BetterTTV
    pub bttv_emotes: bool,
    pub bttv_badges: bool,
    pub bttv_modifiers: bool,
    pub deleted: Deleted,
    pub highlight: Vec<String>,
    pub blocked_words: Vec<String>,
    pub ignored: Vec<String>,
    pub split_chat: bool,
    pub chat_left: bool,
    pub anon_chat: bool,
    pub hide_bots: bool,
    pub completion: bool,
    // FrankerFaceZ
    pub ffz_emotes: bool,
    pub ffz_badges: bool,
    pub ffz_effects: bool,
    pub animate: Animate,
    pub readable_names: bool,
    pub compressor: bool,
    pub stats: bool,
    pub hide_viewers: bool,
    pub first_messages: bool,
    pub seventv: bool,
    // chat
    pub chat_open: bool,
    pub chat_width: f32,
    pub chat_font: f32,
    pub emote_size: f32,
    pub timestamps: bool,
    pub badges: bool,
    pub notices: bool,
    pub smooth_chat: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: ThemePref::Dark,
            ambient: true,
            always_on_top: false,
            sidebar_open: true,
            nav_order: vec![],
            quality: 0,
            low_latency: true,
            hwdec: true,
            volume: 70.0,
            wheel_volume: false,
            speed: 1.0,
            miniplayer: true,
            theater: false,
            popout_rect: None,
            download_dir: String::new(),
            block_ads: true,
            ads_blocked: 0,
            hidden_channels: vec![],
            hidden_categories: vec![],
            hide_reruns: false,
            stream_lang: String::new(),
            bttv_emotes: true,
            bttv_badges: true,
            bttv_modifiers: true,
            deleted: Deleted::Dim,
            highlight: vec![],
            blocked_words: vec![],
            ignored: vec![],
            split_chat: false,
            chat_left: false,
            anon_chat: false,
            hide_bots: false,
            completion: true,
            ffz_emotes: true,
            ffz_badges: true,
            ffz_effects: true,
            animate: Animate::Always,
            readable_names: true,
            compressor: false,
            stats: true,
            hide_viewers: false,
            first_messages: true,
            seventv: false,
            chat_open: true,
            chat_width: 350.0,
            chat_font: 13.5,
            emote_size: 28.0,
            timestamps: false,
            badges: true,
            notices: true,
            smooth_chat: true,
        }
    }
}

impl Settings {
    pub fn downloads(&self) -> PathBuf {
        let d = self.download_dir.trim().trim_matches('"');
        if d.is_empty() { crate::tools::downloads_dir() } else { PathBuf::from(d) }
    }
}

/// A recording or clip that was downloaded.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub title: String,
    pub user: String,
    pub path: String,
    /// unix seconds
    pub when: i64,
    pub size: u64,
    /// (downloads from before these were kept have none of them)
    pub channel: User,
    pub thumb: String,
    pub game: String,
    /// where you were in it, and how long it is
    pub at: f64,
    pub secs: f64,
}

/// Where you were in a recording.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Watched {
    pub id: String,
    pub title: String,
    pub user: User,
    pub thumb: String,
    pub at: f64,
    pub secs: f64,
    /// unix seconds
    pub when: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    /// channels followed in this app (no account needed)
    pub follows: Vec<User>,
    /// categories followed in this app
    pub categories: Vec<Category>,
    /// newest first
    pub watched: Vec<Watched>,
    pub searches: Vec<String>,
    /// downloads, newest first
    pub saved: Vec<Saved>,
}

impl Library {
    pub fn follows(&self, login: &str) -> bool {
        self.follows.iter().any(|u| u.login == login)
    }

    pub fn follows_category(&self, slug: &str) -> bool {
        self.categories.iter().any(|c| c.slug == slug)
    }

    /// Remembers the place in a recording; near its end it counts as finished (0).
    pub fn remember(&mut self, mut w: Watched) {
        if w.secs > 0.0 && w.at > w.secs - 30.0 {
            w.at = 0.0;
        }
        self.watched.retain(|o| o.id != w.id);
        self.watched.insert(0, w);
        self.watched.truncate(200);
    }

    /// The same for a downloaded file.
    pub fn remember_saved(&mut self, path: &str, at: f64, secs: f64) {
        if let Some(s) = self.saved.iter_mut().find(|s| s.path == path) {
            s.at = if secs > 0.0 && at > secs - 30.0 { 0.0 } else { at };
            s.secs = secs;
        }
    }

    pub fn position(&self, id: &str) -> Option<&Watched> {
        self.watched.iter().find(|w| w.id == id)
    }

    pub fn add_search(&mut self, q: &str) {
        self.searches.retain(|s| s != q);
        self.searches.insert(0, q.to_string());
        self.searches.truncate(30);
    }
}

fn load<T: Default + for<'a> Deserialize<'a>>(name: &str) -> T {
    std::fs::read(data_dir().join(name)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save<T: Serialize>(name: &str, v: &T) {
    let path = data_dir().join(name);
    let tmp = path.with_extension("tmp");
    if let Ok(b) = serde_json::to_vec(v) {
        if std::fs::write(&tmp, b).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

pub fn load_settings() -> Settings {
    load("settings.json")
}

pub fn save_settings(s: &Settings) {
    save("settings.json", s)
}

pub fn load_library() -> Library {
    load("library.json")
}

pub fn save_library(l: &Library) {
    save("library.json", l)
}

/// The sidebar's rows in the saved order; new ones go where they are by default.
pub fn nav_order(saved: &[String]) -> Vec<&'static str> {
    const ALL: [&str; 5] = ["home", "browse", "history", "downloads", "settings"];
    let mut out: Vec<&'static str> = saved.iter().filter_map(|s| ALL.iter().find(|a| *a == s).copied()).collect();
    for (i, a) in ALL.iter().enumerate() {
        if !out.contains(a) {
            out.insert(i.min(out.len()), a);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearly_finished_recordings_start_over() {
        let mut l = Library::default();
        l.remember(Watched { id: "1".into(), at: 100.0, secs: 1000.0, ..Default::default() });
        l.remember(Watched { id: "2".into(), at: 990.0, secs: 1000.0, ..Default::default() });
        l.remember(Watched { id: "1".into(), at: 200.0, secs: 1000.0, ..Default::default() });
        assert_eq!(l.watched.iter().map(|w| (w.id.as_str(), w.at)).collect::<Vec<_>>(), [("1", 200.0), ("2", 0.0)]);
    }

    #[test]
    fn downloads_go_on_where_you_were() {
        // (one saved before places were kept)
        let mut l: Library = serde_json::from_str(r#"{"saved":[{"title":"t","user":"u","path":"a.mp4","when":1,"size":2}]}"#).unwrap();
        assert_eq!((l.saved[0].at, l.saved[0].channel.login.as_str()), (0.0, ""));
        l.remember_saved("a.mp4", 100.0, 1000.0);
        assert_eq!(l.saved[0].at, 100.0);
        l.remember_saved("a.mp4", 990.0, 1000.0);
        assert_eq!(l.saved[0].at, 0.0);
    }

    #[test]
    fn order_keeps_new_rows() {
        assert_eq!(nav_order(&["settings".into(), "home".into(), "gone".into()]), ["settings", "browse", "history", "downloads", "home"]);
    }
}
