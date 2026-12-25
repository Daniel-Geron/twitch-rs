//! App state, navigation, background requests and keyboard shortcuts. Drawing lives in
//! `views.rs` (pages) and `watch.rs` (the player, its chat and what's around it).

use crate::anim::Sprites;
use crate::auth;
use crate::backend;
use crate::chat::Chat;
use crate::download::{self, Item};
use crate::emotes::{self, Globals};
use crate::hls::{self, LiveStatus};
use crate::images::{Glow, Images, Pool};
use crate::irc;
use crate::player::{Options, Player, Source, Wake};
use crate::store::{self, Library, Settings, ThemePref, Watched};
use crate::theme::{self, Pal};
use crate::tw::{self, Category, CategoryPage, Channel, Chapter, Clip, Link, Me, Period, Replayed, Results, Storyboard, Stream, User, Video};
use egui::Key;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Something asked from Twitch.
pub struct Load<T> {
    pub data: Option<T>,
    pub error: Option<String>,
    pub loading: bool,
    pub at: Option<Instant>,
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Load { data: None, error: None, loading: false, at: None }
    }
}

impl<T> Load<T> {
    /// Whether to ask now: never asked, or the answer is older than `age`. Marks it asked.
    fn ask(&mut self, age: Duration) -> bool {
        let due = !self.loading && self.at.is_none_or(|t| t.elapsed() > age);
        if due {
            self.loading = true;
            self.error = None;
            self.at = Some(Instant::now());
        }
        due
    }

    pub fn set(&mut self, r: Result<T, String>) {
        self.loading = false;
        self.at = Some(Instant::now());
        match r {
            Ok(v) => self.data = Some(v),
            // (what's shown already stays when a refresh fails)
            Err(e) if self.data.is_none() => self.error = Some(e),
            Err(_) => {}
        }
    }
}

const FOREVER: Duration = Duration::from_secs(1 << 30);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ChannelTab {
    #[default]
    Home,
    Videos,
    Clips,
    Schedule,
    About,
}

pub struct ChannelState {
    pub login: String,
    pub tab: ChannelTab,
    pub data: Load<Channel>,
    pub period: Period,
    pub clips: Load<Vec<Clip>>,
    /// Videos: the most watched first
    pub popular: bool,
    pub popular_list: Load<Vec<Video>>,
}

impl ChannelState {
    pub fn new(login: String) -> ChannelState {
        ChannelState { login, tab: ChannelTab::Home, data: Load::default(), period: Period::Week, clips: Load::default(), popular: false, popular_list: Load::default() }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CategoryTab {
    #[default]
    Live,
    Videos,
    Clips,
}

pub struct CategoryState {
    pub slug: String,
    pub tab: CategoryTab,
    /// the channels with the fewest viewers first
    pub fewest: bool,
    pub data: Load<CategoryPage>,
    /// clips of another time than the week's (which come with the page)
    pub period: Period,
    pub clips: Load<Vec<Clip>>,
}

/// Live channels with a tag.
pub struct TagState {
    pub tag: String,
    pub data: Load<Vec<Stream>>,
}

pub struct SearchState {
    pub query: String,
    pub data: Load<Results>,
}

pub enum Page {
    Home,
    Browse,
    Category(CategoryState),
    Channel(Box<ChannelState>),
    Search(SearchState),
    Tag(TagState),
    Watch,
    History,
    Downloads,
    Settings,
}

impl Page {
    /// Tells pages apart (for scroll positions and fading in).
    pub fn key(&self) -> String {
        match self {
            Page::Home => "home".into(),
            Page::Browse => "browse".into(),
            Page::Category(c) => format!("cat {}", c.slug),
            Page::Channel(c) => format!("ch {}", c.login),
            Page::Search(s) => format!("s {}", s.query),
            Page::Tag(t) => format!("tag {}", t.tag),
            Page::Watch => "watch".into(),
            Page::History => "history".into(),
            Page::Downloads => "downloads".into(),
            Page::Settings => "settings".into(),
        }
    }
}

/// What's playing, and what's known about it.
pub struct Now {
    pub source: Source,
    pub user: User,
    pub title: String,
    pub game: String,
    pub game_slug: String,
    pub tags: Vec<String>,
    pub thumb: String,
    /// live: how many watch, since when, and the recording so far
    pub viewers: u64,
    pub started: i64,
    pub live_vod: Option<String>,
    /// the channel is live: `source` is its stream, or (rewound) the recording of it
    pub live: bool,
    /// recordings and clips
    pub video: Option<Video>,
    pub clip: Option<Clip>,
    pub storyboard: Option<Arc<Storyboard>>,
    /// a recording's parts, by category
    pub chapters: Vec<Chapter>,
    pub channel: Load<Channel>,
    pub refreshed: Instant,
    pub last_save: Instant,
    /// when it was last opened again because it stood still
    pub retried: Option<Instant>,
}

impl Now {
    /// Recordings and downloads play at the speed picked last.
    pub fn keeps_speed(&self) -> bool {
        !self.live && matches!(self.source, Source::Vod(_) | Source::File(_))
    }

    /// Watching a live stream behind its live edge.
    pub fn behind(&self) -> bool {
        self.live && matches!(self.source, Source::Vod(_))
    }

    pub fn url(&self) -> String {
        match &self.source {
            _ if self.live => format!("https://www.twitch.tv/{}", self.user.login),
            Source::Live(l) => format!("https://www.twitch.tv/{l}"),
            Source::Vod(id) => format!("https://www.twitch.tv/videos/{id}"),
            Source::Clip(s) => format!("https://clips.twitch.tv/{s}"),
            Source::File(_) => String::new(),
        }
    }

    /// Seconds since the stream began.
    pub fn uptime(&self) -> f64 {
        if self.started == 0 { 0.0 } else { (chrono::Utc::now().timestamp() - self.started).max(0) as f64 }
    }

    /// What its picture and colors are remembered by.
    pub fn key(&self) -> &str {
        match &self.source {
            Source::Live(l) => l,
            Source::Vod(i) => i,
            Source::Clip(s) => s,
            Source::File(p) => p,
        }
    }

    /// The downloaded file that's playing.
    pub fn file(&self) -> Option<&str> {
        if let Source::File(p) = &self.source { Some(p) } else { None }
    }
}

pub enum Msg {
    Browse(Result<(Vec<Stream>, Vec<Category>), String>),
    Category(String, Result<CategoryPage, String>),
    Channel(String, Result<Channel, String>),
    Clips(String, Period, Result<Vec<Clip>, String>),
    Search(String, Result<Results, String>),
    Tag(String, Result<Vec<Stream>, String>),
    /// a channel opened by its name: its stream, when it's live
    Opened(String, Option<Stream>),
    CategoryClips(String, Period, Result<Vec<Clip>, String>),
    Popular(String, Result<Vec<Video>, String>),
    Chapters(String, Vec<Chapter>),
    /// the channels followed in this app, with their streams
    Follows(Result<Vec<(User, Option<Stream>)>, String>),
    Me(Result<Me, String>),
    SignedIn(Result<(), String>),
    /// the channel playing: its stream as it is now
    Refresh(String, Option<Stream>),
    VideoInfo(String, Result<Video, String>),
    ClipInfo(Result<Clip, String>),
    Storyboard(String, Option<Storyboard>),
    Chat(u64, Vec<irc::Event>),
    Replay(u64, u64, Result<(Vec<Replayed>, bool), String>),
    Globals(Globals),
    ChannelEmotes(String, emotes::Channel),
    Badges(String, tw::Badges),
    MyEmotes(tw::EmoteGroups),
    Sent(Result<(), String>),
    /// someone's card in chat: who, and when they joined and their followers
    Card(User, Option<(i64, u64)>),
    /// what a recording or clip can be saved as, by its id
    Qualities(String, Result<Vec<download::Quality>, String>),
    /// a media key, headset button or Windows' media flyout
    Media(crate::media::Press),
    /// the folder picked for downloads (`None`: changed their mind)
    Folder(Option<std::path::PathBuf>),
    /// a download went to the Recycle Bin (false: they said no)
    Deleted(String, Result<bool, ()>),
}

/// What the Undo button on a message takes back.
pub enum Undo {
    Channel(String),
    Category(String),
    Unfollow(User),
    UnfollowCategory(Category),
    Ignored(String),
    Watched(Watched),
    AllWatched(Vec<Watched>),
}

pub enum Act {
    Go(Page),
    Back,
    Forward,
    /// a channel's live stream (or its page, when it's offline)
    Watch(Stream),
    Video(Video, Option<f64>),
    Clip(Clip),
    /// a downloaded file; true: from the start
    Saved(store::Saved, bool),
    Channel(String),
    Category(String),
    Search(String),
    /// live channels with this tag
    Tag(String),
    Open(Link),
    Browser(String),
    Copy(String, &'static str),
    Follow(User),
    Unfollow(String),
    FollowCategory(Category),
    UnfollowCategory(String),
    /// hides someone's messages in chat: login, name
    Ignore(String, String),
    ForgetSearches,
    HideChannel(String),
    HideCategory(String),
    Seek(f64),
    GoLive,
    FromStart,
    Reload,
    PopOut,
    PopIn,
    Theme(ThemePref),
    SignIn(&'static str),
    SignOut,
    Refresh,
    /// sends what's in the chat box
    Send,
    ForgetWatched(String),
    /// takes a search off the recent ones
    ForgetSearch(String),
    /// empties Continue watching
    ForgetAllWatched,
    /// asks what to save of it
    Download(Item),
    /// puts a downloaded file in the Recycle Bin
    DeleteSaved(String),
    PickFolder,
    Undo,
    Shortcuts,
}

/// The speeds offered for recordings, clips and downloads.
pub const SPEEDS: [f64; 9] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

pub struct App {
    pub ctx: egui::Context,
    pub pal: Pal,
    pub settings: Settings,
    /// the settings the emotes were last sorted out for
    emote_settings: (bool, bool, bool),
    pub lib: Library,
    pub settings_dirty: bool,
    pub lib_dirty: bool,
    last_save: Instant,
    pub images: Images,
    pub sprites: Sprites,
    pub player: Option<Player>,
    pub player_error: Option<String>,
    pub page: Page,
    pub back: Vec<Page>,
    /// pages left with Back, for Forward
    pub forward: Vec<Page>,
    pub browse: Load<(Vec<Stream>, Vec<Category>)>,
    /// Browse shows channels, not categories
    pub browse_live: bool,
    /// channels followed here that are live
    pub local_live: Load<Vec<Stream>>,
    pub me: Load<Me>,
    pub signing_in: bool,
    pub search_text: String,
    pub search_focus: bool,
    /// the search suggestion picked with the arrow keys
    pub suggest_sel: Option<usize>,
    /// narrows the lists on Browse and category pages
    pub filter: String,
    /// all offline followed channels in the sidebar, not just the first few
    pub side_all: bool,
    /// the page on screen and when it appeared (it fades in)
    pub page_key: String,
    pub page_since: f64,
    pub page_fade: f32,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub wake: Wake,
    pub now: Option<Now>,
    pub chat: Option<Chat>,
    chat_run: u64,
    pub globals: Globals,
    globals_asked: bool,
    pub status: LiveStatus,
    pub fullscreen: bool,
    pub toast: Option<(String, Instant)>,
    pub undo: Option<Undo>,
    /// the sidebar slid over the page, where it has no place of its own
    pub drawer: bool,
    /// (it has one on this page)
    pub can_side: bool,
    /// the list of keys is open
    pub shortcuts: bool,
    pub mouse_moved: Instant,
    pub last_mouse: egui::Pos2,
    pub on_top: bool,
    pub settings_section: usize,
    /// what's typed in the settings' lists, by list
    pub drafts: HashMap<&'static str, String>,
    pub video_rect: Option<egui::Rect>,
    pub video_holes: Vec<egui::Rect>,
    /// full screen: the bars, to be drawn by mpv over the video (see-through), and where the
    /// video window starts (pixels); `overlay_video` while they are
    pub overlay_rects: Vec<egui::Rect>,
    /// the seek bar's preview popup in full screen, drawn by mpv on top of the bars
    pub seek_tip: Option<egui::Rect>,
    pub overlay_origin: [i32; 2],
    pub overlay_video: bool,
    /// the controls sit in the ambient glow: see-through, so it shows
    pub controls_in_glow: bool,
    /// this frame's backdrop tint (for soft edges painted in the page's own background)
    pub backdrop: Option<crate::look::Backdrop>,
    /// ambient mode: the glow shown (fading from `glow_from` to `glow_to`, keyed by what it's
    /// from, since `glow_since`)
    pub glow_key: String,
    pub glow_from: Option<Arc<Glow>>,
    pub glow_to: Option<Arc<Glow>>,
    pub glow_shown: Option<Arc<Glow>>,
    pub glow_since: f64,
    /// the pop-out player window, when the video is in it
    pub popout: Option<crate::popout::Popout>,
    /// Windows' media controls, once the window is there (`None` after trying: unavailable)
    media: Option<crate::media::Media>,
    media_tried: bool,
    /// being saved (and ones that failed, until they're removed)
    pub downloads: Vec<download::Job>,
    pub dl_ask: Option<crate::downloads::Ask>,
    /// the downloads still on the disk, and when that was looked up
    pub saved_there: Vec<store::Saved>,
    pub saved_checked: Option<Instant>,
}

pub fn spawn(tx: &Sender<Msg>, wake: &Wake, f: impl FnOnce() -> Msg + Send + 'static) {
    let (tx, wake) = (tx.clone(), wake.clone());
    std::thread::spawn(move || {
        let _ = tx.send(f());
        wake();
    });
}

impl App {
    pub fn new(ctx: &egui::Context) -> App {
        theme::setup_fonts(ctx);
        theme::setup_style(ctx);
        let (tx, rx) = channel();
        let c2 = ctx.clone();
        let wake: Wake = Arc::new(move || c2.request_repaint());
        let pool = Pool::new(6);
        crate::images::prune_cache();
        let settings = store::load_settings();
        let mut app = App {
            ctx: ctx.clone(),
            pal: theme::pal(true),
            images: Images::new(ctx, pool.clone()),
            sprites: Sprites::new(ctx, pool),
            emote_settings: (settings.bttv_emotes, settings.ffz_emotes, settings.seventv),
            settings,
            lib: store::load_library(),
            settings_dirty: false,
            lib_dirty: false,
            last_save: Instant::now(),
            player: None,
            player_error: None,
            page: Page::Home,
            back: vec![],
            forward: vec![],
            browse: Load::default(),
            browse_live: false,
            local_live: Load::default(),
            me: Load::default(),
            signing_in: false,
            search_text: String::new(),
            search_focus: false,
            suggest_sel: None,
            filter: String::new(),
            side_all: false,
            page_key: String::new(),
            page_since: 0.0,
            page_fade: 1.0,
            tx,
            rx,
            wake,
            now: None,
            chat: None,
            chat_run: 0,
            globals: Globals::default(),
            globals_asked: false,
            status: LiveStatus::default(),
            fullscreen: false,
            toast: None,
            undo: None,
            drawer: false,
            can_side: true,
            shortcuts: false,
            mouse_moved: Instant::now(),
            last_mouse: egui::Pos2::ZERO,
            on_top: false,
            settings_section: 0,
            drafts: HashMap::new(),
            video_rect: None,
            video_holes: vec![],
            overlay_rects: vec![],
            seek_tip: None,
            overlay_origin: [0, 0],
            overlay_video: false,
            controls_in_glow: false,
            backdrop: None,
            glow_key: String::new(),
            glow_from: None,
            glow_to: None,
            glow_shown: None,
            glow_since: 0.0,
            popout: None,
            media: None,
            media_tried: false,
            downloads: vec![],
            dl_ask: None,
            saved_there: vec![],
            saved_checked: None,
        };
        auth::load();
        app.apply_theme();
        if app.settings.always_on_top {
            app.set_on_top(true);
        }
        // the video window is made up front; mpv itself starts with the first video and quits
        // when it's closed, so browsing doesn't hold its memory
        let hwnd = backend::HWND.load(std::sync::atomic::Ordering::Relaxed);
        if hwnd != 0 {
            app.player = Some(Player::new(hwnd));
        }
        // command line: a Twitch link, a search, `--page browse|history|downloads|settings`, `--section n`
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match a.as_str() {
                "--page" => match it.next().map(String::as_str) {
                    Some("browse") => app.page = Page::Browse,
                    Some("history") => app.page = Page::History,
                    Some("downloads") => app.page = Page::Downloads,
                    Some("settings") => app.page = Page::Settings,
                    _ => {}
                },
                "--section" => app.settings_section = it.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                a => app.act(Act::Search(a.to_string())),
            }
        }
        app
    }

    pub fn apply_theme(&self) {
        self.ctx.set_theme(match self.settings.theme {
            ThemePref::Dark => egui::ThemePreference::Dark,
            ThemePref::Light => egui::ThemePreference::Light,
            ThemePref::System => egui::ThemePreference::System,
        });
    }

    pub fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
        self.undo = None;
        self.ctx.request_repaint();
    }

    /// The same, with a button that takes it back.
    fn toast_undo(&mut self, s: impl Into<String>, undo: Undo) {
        self.toast(s);
        self.undo = Some(undo);
    }

    pub fn set_on_top(&mut self, on: bool) {
        self.on_top = on;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if on { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal }));
    }

    // ------------------------------------------------------------------ what to show

    /// uBlock-style hiding: channels and categories you never want to see, and reruns.
    pub fn shows(&self, s: &Stream) -> bool {
        let any = |v: &[String], x: &str| v.iter().any(|h| h.eq_ignore_ascii_case(x));
        !(any(&self.settings.hidden_channels, &s.user.login) || any(&self.settings.hidden_categories, &s.game) || (self.settings.hide_reruns && s.rerun))
    }

    pub fn shows_category(&self, c: &Category) -> bool {
        !self.settings.hidden_categories.iter().any(|h| h.eq_ignore_ascii_case(&c.name))
    }

    pub fn account_follows(&self, login: &str) -> bool {
        self.me.data.as_ref().is_some_and(|m| m.follows.iter().any(|u| u.login == login))
    }

    /// Followed channels that are live, the most watched first.
    pub fn live_follows(&self) -> Vec<Stream> {
        let mut v: Vec<Stream> = self.me.data.iter().flat_map(|m| m.live.iter()).chain(self.local_live.data.iter().flatten()).cloned().collect();
        v.sort_by(|a, b| b.viewers.cmp(&a.viewers).then_with(|| a.user.login.cmp(&b.user.login)));
        let mut seen = std::collections::HashSet::new();
        v.retain(|s| seen.insert(s.user.login.clone()) && !(self.settings.hide_reruns && s.rerun));
        v
    }

    /// Followed channels that aren't.
    pub fn offline_follows(&self) -> Vec<User> {
        let live = self.live_follows();
        let mut seen: std::collections::HashSet<&str> = live.iter().map(|s| s.user.login.as_str()).collect();
        let all = self.lib.follows.iter().chain(self.me.data.iter().flat_map(|m| m.follows.iter()));
        all.filter(|u| seen.insert(u.login.as_str())).cloned().collect()
    }

    // ------------------------------------------------------------------ navigation

    pub fn go(&mut self, page: Page) {
        if self.page.key() == page.key() {
            return;
        }
        let old = std::mem::replace(&mut self.page, page);
        self.forward.clear();
        self.back.push(old);
        if self.back.len() > 40 {
            self.back.remove(0);
        }
        self.arrived();
    }

    fn arrived(&mut self) {
        if !matches!(self.page, Page::Watch) {
            if self.fullscreen {
                self.set_fullscreen(false);
            }
            if !self.settings.miniplayer && self.popout.is_none() && self.now.is_some() {
                self.close_video();
            }
        }
        self.filter.clear();
        // the search box shows the query of the page on screen
        if !self.search_focus_active() {
            self.search_text = if let Page::Search(s) = &self.page { s.query.clone() } else { String::new() };
        }
    }

    pub fn go_back(&mut self) {
        if self.fullscreen {
            self.set_fullscreen(false);
            return;
        }
        let mut p = self.back.pop().unwrap_or(Page::Home);
        if matches!(p, Page::Watch) && self.now.is_none() {
            p = self.back.pop().unwrap_or(Page::Home);
        }
        if p.key() == self.page.key() {
            return;
        }
        let left = std::mem::replace(&mut self.page, p);
        self.forward.push(left);
        self.arrived();
    }

    pub fn go_forward(&mut self) {
        let Some(mut p) = self.forward.pop() else { return };
        if matches!(p, Page::Watch) && self.now.is_none() {
            match self.forward.pop() {
                Some(q) => p = q,
                None => return,
            }
        }
        let left = std::mem::replace(&mut self.page, p);
        self.back.push(left);
        self.arrived();
    }

    pub fn set_fullscreen(&mut self, on: bool) {
        if on {
            self.pop_in();
        }
        self.fullscreen = on;
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        // keep mpv's corner text below our full-screen title bar
        if let Some(p) = &self.player {
            p.set("osd-margin-y", json!(if on { 66 } else { 12 }));
        }
        self.mouse_moved = Instant::now();
    }

    /// Moves the video into the always-on-top pop-out window.
    pub fn pop_out(&mut self) {
        if self.popout.is_some() || self.now.is_none() {
            return;
        }
        if self.fullscreen {
            self.set_fullscreen(false);
        }
        let main = backend::HWND.load(std::sync::atomic::Ordering::Relaxed);
        let Some(p) = &self.player else { return };
        self.popout = crate::popout::Popout::open(p.host(), main, self.settings.popout_rect, self.wake.clone());
        backend::SHOW_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Puts the video back into the app.
    pub fn pop_in(&mut self) {
        if let Some(po) = self.popout.take() {
            po.close();
        }
        if let Some(p) = &mut self.player {
            p.replace_next();
        }
    }

    // ------------------------------------------------------------------ playback

    fn options(&self) -> Options {
        let dir = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from).unwrap_or_default().join("Pictures").join("Twitch");
        Options {
            volume: self.settings.volume,
            hwdec: self.settings.hwdec,
            quality: self.settings.quality,
            low_latency: self.settings.low_latency,
            block_ads: self.settings.block_ads,
            compressor: self.settings.compressor,
            // (a live stream you rewind isn't a recording you sit down for)
            speed: if self.now.as_ref().is_some_and(Now::keeps_speed) { self.settings.speed } else { 1.0 },
            screenshot_dir: dir,
        }
    }

    fn load_source(&mut self, start: f64) {
        self.player_error = None;
        self.status = LiveStatus::default();
        let (o, wake) = (self.options(), self.wake.clone());
        let (Some(n), Some(p)) = (&self.now, &mut self.player) else { return };
        if let Err(e) = p.load(n.source.clone(), start, &o, wake) {
            self.player_error = Some(e);
        }
    }

    fn start(&mut self, now: Now, at: f64) {
        self.save_position();
        let chat_for = |n: &Now| (n.user.login.clone(), matches!(n.source, Source::Live(_)), if let Source::Vod(id) = &n.source { id.clone() } else { String::new() });
        let same_chat = self.now.as_ref().is_some_and(|o| chat_for(o) == chat_for(&now)) && self.chat.is_some();
        self.now = Some(now);
        if !same_chat {
            self.open_chat();
        }
        self.load_source(at);
        if !matches!(self.page, Page::Watch) && self.popout.is_none() {
            self.go(Page::Watch);
        }
        self.load_storyboard();
        let Some(n) = &mut self.now else { return };
        if !n.user.login.is_empty() && n.channel.ask(FOREVER) {
            let login = n.user.login.clone();
            spawn(&self.tx, &self.wake, move || Msg::Channel(login.clone(), tw::channel(&login)));
        }
    }

    fn blank(source: Source, user: User) -> Now {
        Now {
            source,
            user,
            title: String::new(),
            game: String::new(),
            game_slug: String::new(),
            tags: vec![],
            thumb: String::new(),
            viewers: 0,
            started: 0,
            live_vod: None,
            live: false,
            video: None,
            clip: None,
            storyboard: None,
            chapters: vec![],
            channel: Load::default(),
            refreshed: Instant::now(),
            last_save: Instant::now(),
            retried: None,
        }
    }

    pub fn watch(&mut self, s: Stream) {
        if self.now.as_ref().is_some_and(|n| n.live && n.user.login == s.user.login) && self.player_error.is_none() {
            // already on: just show it
            if self.popout.is_some() {
                self.pop_in();
            }
            self.go(Page::Watch);
            return;
        }
        let mut n = App::blank(Source::Live(s.user.login.clone()), s.user.clone());
        n.live = true;
        update_live(&mut n, s);
        self.start(n, 0.0);
    }

    /// Shows what's playing again instead of opening it anew (from the start: `again`).
    fn show_again(&mut self, source: &Source, again: bool) -> bool {
        let on = self.now.as_ref().is_some_and(|n| n.source == *source && !n.live) && self.player_error.is_none() && self.player.as_ref().is_some_and(|p| p.snapshot(|s| s.error.is_none()));
        if on {
            if again {
                self.seek(0.0);
            }
            if self.popout.is_some() {
                self.pop_in();
            }
            self.go(Page::Watch);
        }
        on
    }

    pub fn play_video(&mut self, v: Video, at: Option<f64>) {
        if self.show_again(&Source::Vod(v.id.clone()), at == Some(0.0)) {
            return;
        }
        let at = at.unwrap_or_else(|| self.lib.position(&v.id).map_or(0.0, |w| w.at));
        let mut n = App::blank(Source::Vod(v.id.clone()), v.user.clone());
        (n.title, n.game, n.thumb) = (v.title.clone(), v.game.clone(), v.thumb.clone());
        n.video = Some(v);
        self.start(n, at);
    }

    pub fn play_clip(&mut self, c: Clip) {
        if self.show_again(&Source::Clip(c.slug.clone()), false) {
            return;
        }
        let mut n = App::blank(Source::Clip(c.slug.clone()), c.user.clone());
        (n.title, n.game, n.thumb) = (c.title.clone(), c.game.clone(), c.thumb.clone());
        n.clip = Some(c);
        self.start(n, 0.0);
    }

    pub fn play_saved(&mut self, s: store::Saved, again: bool) {
        let source = Source::File(s.path.clone());
        if self.show_again(&source, again) {
            return;
        }
        let user = if s.channel.login.is_empty() { User { name: s.user, ..Default::default() } } else { s.channel };
        let mut n = App::blank(source, user);
        (n.title, n.game, n.thumb) = (s.title, s.game, s.thumb);
        self.start(n, if again { 0.0 } else { s.at });
    }

    fn load_storyboard(&mut self) {
        let Some(n) = &self.now else { return };
        let id = match (&n.source, &n.live_vod) {
            (Source::Vod(id), _) => id.clone(),
            (Source::Live(_), Some(id)) => id.clone(),
            _ => return,
        };
        let known = n.video.as_ref().map(|v| v.storyboard.clone()).filter(|s| !s.is_empty());
        if matches!(n.source, Source::Vod(_)) && !n.live {
            let id = id.clone();
            spawn(&self.tx, &self.wake, move || Msg::Chapters(id.clone(), tw::chapters(&id).unwrap_or_default()));
        }
        spawn(&self.tx, &self.wake, move || {
            let url = known.or_else(|| tw::video_info(&id).ok().map(|v| v.storyboard));
            Msg::Storyboard(id, url.and_then(|u| Storyboard::load(&u)))
        });
    }

    /// Seeks. A live stream can be rewound: that plays the recording of it so far, and going
    /// to its end plays it live again.
    pub fn seek(&mut self, t: f64) {
        let Some(n) = &mut self.now else { return };
        let Some(p) = &self.player else { return };
        if !n.live {
            p.seek_to(t);
            return;
        }
        let up = n.uptime();
        if t > up - 30.0 {
            if n.behind() {
                self.act(Act::GoLive);
            }
            return;
        }
        let (opened, loading) = p.snapshot(|s| (s.duration, s.loading));
        if n.behind() && !loading && t < opened - 5.0 {
            p.seek_to(t);
            return;
        }
        let Some(vod) = n.live_vod.clone() else {
            self.toast("This channel doesn't keep recordings, so it can't be rewound.");
            return;
        };
        n.source = Source::Vod(vod);
        self.load_source(t.max(0.0));
        // what was said back then, instead of what's said now
        self.open_chat();
    }

    pub fn set_speed(&mut self, s: f64) {
        if let Some(pl) = &self.player {
            pl.set("speed", json!(s));
        }
        if self.now.as_ref().is_some_and(Now::keeps_speed) {
            self.settings.speed = s;
            self.settings_dirty = true;
        }
    }

    /// The next speed up or down the list (not at the live edge, where it can't go faster).
    fn step_speed(&mut self, up: bool) {
        let (Some(n), Some(p)) = (&self.now, &self.player) else { return };
        if n.live && !n.behind() {
            return;
        }
        let cur = p.snapshot(|s| s.speed);
        let next = if up { SPEEDS.iter().copied().find(|s| *s > cur + 0.001) } else { SPEEDS.iter().copied().rev().find(|s| *s < cur - 0.001) };
        if let Some(s) = next {
            self.set_speed(s);
            self.toast(format!("Speed {}×", crate::watch::trim_num(s)));
        }
    }

    pub fn seek_by(&mut self, dt: f64) {
        let Some(p) = &self.player else { return };
        let t = p.snapshot(|s| s.time);
        match &self.now {
            Some(n) if n.live => {
                let at = if n.behind() { t } else { n.uptime() - 30.0 };
                if n.behind() || dt < 0.0 {
                    p.seek_hint(dt);
                    self.seek(at + dt);
                }
            }
            _ => p.seek_by(dt),
        }
    }

    pub fn change_volume(&mut self, by: f64) {
        let Some(p) = &self.player else { return };
        let v = (p.snapshot(|s| s.volume) + by).clamp(0.0, 100.0);
        p.set("volume", json!(v));
        p.set("mute", json!(false));
        p.bezel(crate::bezel::Bezel::Volume(v, false));
        self.settings.volume = v;
        self.settings_dirty = true;
    }

    pub fn set_volume(&mut self, v: f64) {
        let v = v.clamp(0.0, 100.0).round();
        if let Some(p) = &self.player {
            p.set("volume", json!(v));
            p.set("mute", json!(false));
        }
        self.settings.volume = v;
        self.settings_dirty = true;
    }

    pub fn screenshot(&mut self) {
        let dir = self.options().screenshot_dir;
        let _ = std::fs::create_dir_all(&dir);
        if let Some(p) = &self.player {
            p.command(json!(["screenshot", "video"]));
            p.osd("Screenshot saved");
        }
        self.toast(format!("Saved in {}", dir.display()));
    }

    pub fn close_video(&mut self) {
        self.pop_in();
        self.save_position();
        if let Some(p) = &mut self.player {
            p.stop();
            p.shut_down();
        }
        self.now = None;
        self.chat = None;
        self.player_error = None;
        if matches!(self.page, Page::Watch) {
            self.go_back();
        }
        self.forward.clear();
    }

    /// Keeps the place in a recording.
    fn save_position(&mut self) {
        let (Some(n), Some(p)) = (&self.now, &self.player) else { return };
        let (at, secs, loading) = p.snapshot(|s| (s.time, s.duration, s.loading));
        if n.live || loading || at < 5.0 {
            return;
        }
        if let Some(path) = n.file() {
            self.lib.remember_saved(path, at, secs);
            self.lib_dirty = true;
            self.saved_checked = None;
            return;
        }
        let Some(v) = &n.video else { return };
        self.lib.remember(Watched { id: v.id.clone(), title: n.title.clone(), user: n.user.clone(), thumb: v.thumb.clone(), at, secs, when: chrono::Utc::now().timestamp() });
        self.lib_dirty = true;
    }

    // ------------------------------------------------------------------ chat

    /// Opens the chat that goes with what's playing.
    pub fn open_chat(&mut self) {
        self.chat = None;
        self.chat_run += 1;
        let Some(n) = &self.now else { return };
        let run = self.chat_run;
        let (login, id) = (n.user.login.clone(), n.user.id.clone());
        let me = if self.settings.anon_chat { String::new() } else { auth::login() };
        let mut chat = match &n.source {
            Source::Live(_) => {
                let (tx, wake) = (self.tx.clone(), self.wake.clone());
                let account = if self.settings.anon_chat { None } else { auth::token().map(|t| (auth::login(), t)) };
                let conn = irc::Chat::join(&login, account, move |e| {
                    let _ = tx.send(Msg::Chat(run, e));
                    wake();
                });
                Chat::live(&login, &id, conn, &me)
            }
            Source::Vod(v) => Chat::of_video(&login, &id, v, &me),
            Source::Clip(_) | Source::File(_) => return,
        };
        chat.reindex(&self.globals, &self.settings);
        self.chat = Some(chat);
        if !std::mem::replace(&mut self.globals_asked, true) {
            spawn(&self.tx, &self.wake, || Msg::Globals(Globals::load()));
        }
        self.load_chat_extras();
    }

    /// The channel's emotes and badges (once its id is known).
    fn load_chat_extras(&mut self) {
        let Some(c) = &self.chat else { return };
        if c.id.is_empty() {
            return;
        }
        let (id, login) = (c.id.clone(), c.login.clone());
        spawn(&self.tx, &self.wake, move || Msg::ChannelEmotes(id.clone(), emotes::Channel::load(&id)));
        spawn(&self.tx, &self.wake, move || Msg::Badges(login.clone(), tw::badges(&login).unwrap_or_default()));
        spawn(&self.tx, &self.wake, || Msg::MyEmotes(tw::my_emotes().unwrap_or_default()));
    }

    fn chat_tick(&mut self) {
        let now = self.ctx.input(|i| i.time);
        // emote services switched on or off
        let want = (self.settings.bttv_emotes, self.settings.ffz_emotes, self.settings.seventv);
        let changed = std::mem::replace(&mut self.emote_settings, want) != want;
        let Some(c) = &mut self.chat else { return };
        if changed {
            c.reindex(&self.globals, &self.settings);
        }
        if c.is_replay() {
            let Some((t, loading)) = self.player.as_ref().map(|p| p.snapshot(|s| (s.time, s.loading))) else { return };
            if loading && t < 1.0 {
                return;
            }
            if let Some((vod, from, page)) = c.follow(t, &self.settings, now) {
                let run = self.chat_run;
                spawn(&self.tx, &self.wake, move || Msg::Replay(run, page, tw::replay(&vod, from)));
            }
        }
    }

    // ------------------------------------------------------------------ requests

    fn ensure_loaded(&mut self) {
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        let signed_in = auth::signed_in();
        // who's live, every minute or so (paused while the window is minimized)
        let seen = !self.ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if seen && signed_in && self.me.ask(Duration::from_secs(90)) {
            spawn(&tx, &wake, || Msg::Me(tw::me()));
        }
        if seen && !self.lib.follows.is_empty() && self.local_live.ask(Duration::from_secs(60)) {
            let logins: Vec<String> = self.lib.follows.iter().map(|u| u.login.clone()).collect();
            spawn(&tx, &wake, move || Msg::Follows(tw::users(&logins)));
        }
        // (the sidebar shows popular channels until some are followed)
        let sidebar = (self.drawer || self.settings.sidebar_open && !matches!(self.page, Page::Watch)) && self.lib.follows.is_empty() && !signed_in;
        if seen && (sidebar || matches!(self.page, Page::Home | Page::Browse)) && self.browse.ask(Duration::from_secs(180)) {
            spawn(&tx, &wake, || Msg::Browse(tw::browse()));
        }
        match &mut self.page {
            Page::Category(c) => {
                if c.data.ask(FOREVER) {
                    let (s, fewest, lang) = (c.slug.clone(), c.fewest, self.settings.stream_lang.clone());
                    spawn(&tx, &wake, move || Msg::Category(s.clone(), tw::category_page(&s, fewest, &lang)));
                }
                if c.tab == CategoryTab::Clips && c.period != Period::Week && c.clips.ask(FOREVER) {
                    let (s, p) = (c.slug.clone(), c.period);
                    spawn(&tx, &wake, move || Msg::CategoryClips(s.clone(), p, tw::category_clips(&s, p)));
                }
            }
            Page::Tag(t) => {
                if t.data.ask(Duration::from_secs(180)) {
                    let (tag, lang) = (t.tag.clone(), self.settings.stream_lang.clone());
                    spawn(&tx, &wake, move || Msg::Tag(tag.clone(), tw::tag_streams(&tag, &lang)));
                }
            }
            Page::Channel(c) => {
                if c.data.ask(FOREVER) {
                    let l = c.login.clone();
                    spawn(&tx, &wake, move || Msg::Channel(l.clone(), tw::channel(&l)));
                }
                if matches!(c.tab, ChannelTab::Clips | ChannelTab::Home) && c.clips.ask(FOREVER) {
                    let (l, p) = (c.login.clone(), c.period);
                    spawn(&tx, &wake, move || Msg::Clips(l.clone(), p, tw::clips(&l, p)));
                }
                if c.tab == ChannelTab::Videos && c.popular && c.popular_list.ask(FOREVER) {
                    let l = c.login.clone();
                    spawn(&tx, &wake, move || Msg::Popular(l.clone(), tw::popular_videos(&l)));
                }
            }
            Page::Search(s) => {
                if s.data.ask(FOREVER) {
                    let q = s.query.clone();
                    spawn(&tx, &wake, move || Msg::Search(q.clone(), tw::search(&q)));
                }
            }
            _ => {}
        }
        self.ctx.request_repaint_after(Duration::from_secs(30));
    }

    /// Loads what's on screen again.
    fn refresh(&mut self) {
        self.me.at = None;
        self.local_live.at = None;
        match &mut self.page {
            Page::Home | Page::Browse => self.browse.at = None,
            Page::Category(c) => (c.data.at, c.clips.at) = (None, None),
            Page::Channel(c) => (c.data.at, c.clips.at, c.popular_list.at) = (None, None, None),
            Page::Search(s) => s.data.at = None,
            Page::Tag(t) => t.data.at = None,
            Page::Watch => self.act(Act::Reload),
            _ => {}
        }
    }

    fn pages(&mut self) -> impl Iterator<Item = &mut Page> {
        std::iter::once(&mut self.page).chain(self.back.iter_mut()).chain(self.forward.iter_mut())
    }

    fn handle(&mut self, m: Msg) {
        let time = self.ctx.input(|i| i.time);
        match m {
            Msg::Browse(r) => self.browse.set(r),
            Msg::Category(slug, r) => {
                if let Some(c) = self.pages().find_map(|p| if let Page::Category(c) = p { (c.slug == slug).then_some(c) } else { None }) {
                    c.data.set(r);
                }
            }
            Msg::Channel(login, r) => {
                if let Some(n) = self.now.as_mut().filter(|n| n.user.login == login && n.channel.loading) {
                    if let Ok(c) = &r {
                        n.user = c.user.clone();
                    }
                    n.channel.set(r.clone());
                    let id = n.user.id.clone();
                    // (opened by name only: now its chat's emotes can be loaded)
                    if let Some(c) = self.chat.as_mut().filter(|c| c.id.is_empty() && c.login == login) {
                        c.id = id;
                        self.load_chat_extras();
                    }
                }
                if let Some(c) = self.pages().find_map(|p| if let Page::Channel(c) = p { (c.login == login && c.data.loading).then_some(c) } else { None }) {
                    c.data.set(r);
                }
            }
            Msg::Clips(login, period, r) => {
                if let Some(c) = self.pages().find_map(|p| if let Page::Channel(c) = p { (c.login == login && c.period == period).then_some(c) } else { None }) {
                    c.clips.set(r);
                }
            }
            Msg::CategoryClips(slug, period, r) => {
                if let Some(c) = self.pages().find_map(|p| if let Page::Category(c) = p { (c.slug == slug && c.period == period).then_some(c) } else { None }) {
                    c.clips.set(r);
                }
            }
            Msg::Opened(login, s) => match s {
                Some(s) => self.watch(s),
                None => self.act(Act::Channel(login)),
            },
            Msg::Tag(tag, r) => {
                if let Some(t) = self.pages().find_map(|p| if let Page::Tag(t) = p { (t.tag == tag).then_some(t) } else { None }) {
                    t.data.set(r);
                }
            }
            Msg::Popular(login, r) => {
                if let Some(c) = self.pages().find_map(|p| if let Page::Channel(c) = p { (c.login == login).then_some(c) } else { None }) {
                    c.popular_list.set(r);
                }
            }
            Msg::Chapters(id, list) => {
                if let Some(n) = self.now.as_mut().filter(|n| n.source == Source::Vod(id.clone())) {
                    // one chapter is no help
                    n.chapters = if list.len() > 1 { list } else { vec![] };
                }
            }
            Msg::Search(q, r) => {
                if let Some(s) = self.pages().find_map(|p| if let Page::Search(s) = p { (s.query == q).then_some(s) } else { None }) {
                    s.data.set(r.map(|mut f| {
                        f.channels.sort_by_key(|(u, _, live)| search_rank(&q, u, live.is_some()));
                        f
                    }));
                }
            }
            Msg::Follows(r) => {
                let r = r.map(|list| {
                    // (pictures and names change)
                    for (u, _) in &list {
                        if let Some(f) = self.lib.follows.iter_mut().find(|f| f.login == u.login || f.id == u.id) {
                            if f != u {
                                *f = u.clone();
                                self.lib_dirty = true;
                            }
                        }
                    }
                    list.into_iter().filter_map(|l| l.1).collect()
                });
                self.local_live.set(r);
            }
            Msg::Me(mut r) => {
                match (&mut r, &self.me.data) {
                    (Err(e), None) => {
                        let e = e.clone();
                        self.toast(e);
                    }
                    (Ok(m), None) if m.no_follows => self.toast("Twitch didn't send the channels you follow. Trying again in a minute."),
                    // a refresh without them: keep what was there
                    (Ok(m), Some(old)) if m.no_follows => {
                        m.follows = old.follows.clone();
                        m.live = old.live.clone();
                    }
                    _ => {}
                }
                if auth::signed_in() {
                    self.me.set(r);
                }
            }
            Msg::SignedIn(r) => {
                self.signing_in = false;
                match r {
                    Ok(()) => {
                        self.me = Load::default();
                        self.toast("Signed in");
                        if self.chat.as_ref().is_some_and(Chat::is_live) {
                            self.open_chat();
                        }
                    }
                    Err(e) => self.toast(e),
                }
            }
            Msg::Refresh(login, s) => {
                let Some(n) = self.now.as_mut().filter(|n| n.user.login == login && n.live) else { return };
                match s {
                    Some(s) => {
                        let had = n.live_vod.is_some();
                        update_live(n, s);
                        if !had && n.live_vod.is_some() {
                            self.load_storyboard();
                        }
                    }
                    None => {}
                }
            }
            Msg::VideoInfo(id, r) => match r {
                Ok(v) => {
                    let at = self.drafts.remove("video-at").and_then(|t| t.parse().ok());
                    self.play_video(v, at);
                }
                Err(e) => self.toast(format!("{e} ({id})")),
            },
            Msg::ClipInfo(r) => match r {
                Ok(c) => self.play_clip(c),
                Err(e) => self.toast(e),
            },
            Msg::Storyboard(id, s) => {
                if let Some(n) = self.now.as_mut().filter(|n| n.source == Source::Vod(id.clone()) || n.live_vod.as_ref() == Some(&id)) {
                    n.storyboard = s.map(Arc::new);
                }
            }
            Msg::Chat(run, events) => {
                if let Some(c) = self.chat.as_mut().filter(|_| run == self.chat_run) {
                    for e in events {
                        c.event(e, &self.settings, time);
                    }
                }
            }
            Msg::Replay(run, page, r) => {
                if let Some(c) = self.chat.as_mut().filter(|_| run == self.chat_run) {
                    c.replayed(page, r);
                }
            }
            Msg::Globals(g) => {
                // (no connection: try again with the next chat)
                self.globals_asked = !g.emotes.is_empty();
                self.globals = g;
                if let Some(c) = &mut self.chat {
                    c.reindex(&self.globals, &self.settings);
                }
            }
            Msg::ChannelEmotes(id, e) => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.id == id) {
                    c.channel = e;
                    c.reindex(&self.globals, &self.settings);
                }
            }
            Msg::Badges(login, b) => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.login == login) {
                    c.badges = b;
                }
            }
            Msg::MyEmotes(e) => {
                if let Some(c) = &mut self.chat {
                    c.set_mine(e);
                }
            }
            Msg::Sent(r) => {
                if let (Err(e), Some(c)) = (r, &mut self.chat) {
                    c.note(&e, time);
                }
            }
            Msg::Card(u, since) => {
                if let Some(c) = self.chat.as_mut().filter(|c| c.card.as_ref().is_some_and(|c| c.0 == u.login)) {
                    c.card_info = Some(u);
                    c.card_since = since;
                }
            }
            Msg::Qualities(id, r) => self.got_qualities(&id, r),
            Msg::Media(p) => self.media_press(p),
            Msg::Folder(dir) => {
                if let Some(d) = dir {
                    self.settings.download_dir = d.to_string_lossy().into_owned();
                    self.settings_dirty = true;
                }
            }
            Msg::Deleted(path, r) => match r {
                Ok(true) => {
                    self.lib.saved.retain(|s| s.path != path);
                    self.lib_dirty = true;
                    self.saved_checked = None;
                    self.toast("Moved to the Recycle Bin");
                }
                Ok(false) => {}
                Err(()) => self.toast("Windows couldn't delete it. Another program may have it open."),
            },
        }
    }

    // ------------------------------------------------------------------ actions

    pub fn act(&mut self, a: Act) {
        match a {
            Act::Go(p) => self.go(p),
            Act::Back => self.go_back(),
            Act::Forward => self.go_forward(),
            Act::Watch(s) => self.watch(s),
            Act::Video(v, at) => self.play_video(v, at),
            Act::Clip(c) => self.play_clip(c),
            Act::Saved(s, again) => self.play_saved(s, again),
            Act::Channel(login) => self.go(Page::Channel(Box::new(ChannelState::new(login)))),
            Act::Category(slug) => self.go(Page::Category(CategoryState { slug, tab: CategoryTab::Live, fewest: false, data: Load::default(), period: Period::Week, clips: Load::default() })),
            Act::Tag(tag) => self.go(Page::Tag(TagState { tag, data: Load::default() })),
            Act::Search(q) => {
                let q = q.trim().to_string();
                if q.is_empty() {
                    return;
                }
                if let Some(l) = tw::parse_link(&q) {
                    self.search_text.clear();
                    self.act(Act::Open(l));
                    return;
                }
                self.lib.add_search(&q);
                self.lib_dirty = true;
                self.go(Page::Search(SearchState { query: q, data: Load::default() }));
            }
            Act::Open(Link::Channel(login)) => {
                // live: play it, else its page (asked first, so what's playing goes on when it
                // isn't live)
                if self.now.as_ref().is_some_and(|n| n.live && n.user.login == login) {
                    self.go(Page::Watch);
                    return;
                }
                spawn(&self.tx, &self.wake, move || Msg::Opened(login.clone(), tw::users(&[login]).ok().and_then(|mut v| v.pop()).and_then(|u| u.1)));
            }
            Act::Open(Link::Video(id, at)) => {
                if at > 0.0 {
                    self.drafts.insert("video-at", at.to_string());
                }
                spawn(&self.tx, &self.wake, move || Msg::VideoInfo(id.clone(), tw::video_info(&id)));
            }
            Act::Open(Link::Clip(slug)) => spawn(&self.tx, &self.wake, move || Msg::ClipInfo(tw::clip_info(&slug))),
            Act::Open(Link::Category(slug)) => self.act(Act::Category(slug)),
            Act::Browser(url) => {
                if url.starts_with("https://") || url.starts_with("http://") {
                    let _ = open::that_detached(url);
                }
            }
            Act::Copy(text, said) => {
                self.ctx.copy_text(text);
                self.toast(said);
            }
            Act::Follow(u) => {
                if !self.lib.follows(&u.login) {
                    self.toast(format!("Following {} in this app", u.name));
                    self.lib.follows.push(u);
                    self.lib_dirty = true;
                    self.local_live.at = None;
                }
            }
            Act::Unfollow(login) => {
                if let Some(u) = self.lib.follows.iter().find(|u| u.login == login).cloned() {
                    self.toast_undo(format!("Unfollowed {}", u.name), Undo::Unfollow(u));
                }
                self.lib.follows.retain(|u| u.login != login);
                if let Some(l) = &mut self.local_live.data {
                    l.retain(|s| s.user.login != login);
                }
                self.lib_dirty = true;
            }
            Act::Ignore(login, name) => {
                if let Some(c) = &mut self.chat {
                    c.lines.retain(|l| l.msg.login != login);
                }
                if !self.settings.ignored.contains(&login) {
                    self.settings.ignored.push(login.clone());
                    self.settings_dirty = true;
                }
                self.toast_undo(format!("{name}'s messages are hidden"), Undo::Ignored(login));
            }
            Act::ForgetSearches => {
                self.lib.searches.clear();
                self.lib_dirty = true;
                self.toast("Recent searches cleared");
            }
            Act::FollowCategory(c) => {
                if !self.lib.follows_category(&c.slug) {
                    self.toast(format!("Following {} in this app", c.name));
                    self.lib.categories.push(c);
                    self.lib_dirty = true;
                }
            }
            Act::UnfollowCategory(slug) => {
                if let Some(c) = self.lib.categories.iter().find(|c| c.slug == slug).cloned() {
                    self.toast_undo(format!("Unfollowed {}", c.name), Undo::UnfollowCategory(c));
                }
                self.lib.categories.retain(|c| c.slug != slug);
                self.lib_dirty = true;
            }
            Act::HideChannel(login) => {
                self.toast_undo(format!("{login} is hidden"), Undo::Channel(login.clone()));
                self.settings.hidden_channels.push(login);
                self.settings_dirty = true;
            }
            Act::HideCategory(name) => {
                self.toast_undo(format!("{name} is hidden"), Undo::Category(name.clone()));
                self.settings.hidden_categories.push(name);
                self.settings_dirty = true;
            }
            Act::Seek(t) => self.seek(t),
            Act::GoLive => {
                let Some(n) = self.now.as_mut().filter(|n| n.live) else { return };
                let was = n.behind();
                n.source = Source::Live(n.user.login.clone());
                if was || self.player.as_ref().is_some_and(|p| p.snapshot(|s| s.paused || s.eof || s.error.is_some())) {
                    self.load_source(0.0);
                }
                if was {
                    self.open_chat();
                }
            }
            Act::FromStart => self.seek(0.0),
            Act::Reload => {
                let at = self.player.as_ref().map_or(0.0, |p| p.snapshot(|s| s.time));
                let live = self.now.as_ref().is_some_and(|n| matches!(n.source, Source::Live(_)));
                self.load_source(if live { 0.0 } else { at });
            }
            Act::PopOut => self.pop_out(),
            Act::PopIn => {
                self.pop_in();
                self.go(Page::Watch);
            }
            Act::Theme(t) => {
                self.settings.theme = t;
                self.settings_dirty = true;
                self.apply_theme();
            }
            Act::SignIn(browser) => {
                if !std::mem::replace(&mut self.signing_in, true) {
                    spawn(&self.tx, &self.wake, move || Msg::SignedIn(auth::sign_in(browser)));
                }
            }
            Act::SignOut => {
                auth::sign_out();
                self.me = Load::default();
                if self.chat.as_ref().is_some_and(Chat::is_live) {
                    self.open_chat();
                }
                self.toast("Signed out");
            }
            Act::Refresh => self.refresh(),
            Act::Send => {
                let Some(c) = &mut self.chat else { return };
                let text = c.input.trim().to_string();
                if text.is_empty() || !auth::signed_in() || c.id.is_empty() {
                    return;
                }
                c.input.clear();
                c.tab = None;
                c.sent.push(text.clone());
                c.sent_at = None;
                let (id, reply) = (c.id.clone(), c.reply.take().map(|r| r.0));
                spawn(&self.tx, &self.wake, move || Msg::Sent(tw::send_chat(&id, &text, reply.as_deref())));
            }
            Act::Download(item) => self.ask_download(item),
            Act::DeleteSaved(path) => {
                // (a file that's playing is in use)
                if self.now.as_ref().is_some_and(|n| n.source == Source::File(path.clone())) {
                    self.close_video();
                }
                let owner = backend::HWND.load(std::sync::atomic::Ordering::Relaxed);
                spawn(&self.tx, &self.wake, move || {
                    let r = crate::tools::recycle(std::path::Path::new(&path), owner);
                    Msg::Deleted(path, r)
                });
            }
            Act::PickFolder => {
                let (from, owner) = (self.settings.downloads(), backend::HWND.load(std::sync::atomic::Ordering::Relaxed));
                spawn(&self.tx, &self.wake, move || Msg::Folder(crate::tools::pick_folder(&from, owner)));
            }
            Act::Shortcuts => self.shortcuts = !self.shortcuts,
            Act::Undo => {
                self.toast = None;
                match self.undo.take() {
                    Some(Undo::Channel(c)) => self.settings.hidden_channels.retain(|x| *x != c),
                    Some(Undo::Category(c)) => self.settings.hidden_categories.retain(|x| *x != c),
                    Some(Undo::Unfollow(u)) => {
                        if !self.lib.follows(&u.login) {
                            self.lib.follows.push(u);
                        }
                        self.local_live.at = None;
                    }
                    Some(Undo::Ignored(login)) => self.settings.ignored.retain(|x| *x != login),
                    Some(Undo::UnfollowCategory(c)) => {
                        if !self.lib.follows_category(&c.slug) {
                            self.lib.categories.push(c);
                        }
                    }
                    Some(Undo::Watched(w)) => {
                        if self.lib.position(&w.id).is_none() {
                            self.lib.watched.push(w);
                            self.lib.watched.sort_by_key(|w| std::cmp::Reverse(w.when));
                        }
                    }
                    Some(Undo::AllWatched(list)) => {
                        for w in list {
                            if self.lib.position(&w.id).is_none() {
                                self.lib.watched.push(w);
                            }
                        }
                        self.lib.watched.sort_by_key(|w| std::cmp::Reverse(w.when));
                    }
                    None => {}
                }
                (self.settings_dirty, self.lib_dirty) = (true, true);
            }
            Act::ForgetSearch(q) => {
                self.lib.searches.retain(|s| *s != q);
                self.lib_dirty = true;
                self.search_focus = true;
            }
            Act::ForgetAllWatched => {
                let all = std::mem::take(&mut self.lib.watched);
                self.toast_undo("Continue watching cleared", Undo::AllWatched(all));
                self.lib_dirty = true;
            }
            Act::ForgetWatched(id) => {
                if let Some(w) = self.lib.position(&id).cloned() {
                    self.toast_undo("Removed from the list", Undo::Watched(w));
                }
                self.lib.watched.retain(|w| w.id != id);
                self.lib_dirty = true;
            }
        }
    }

    // ------------------------------------------------------------------ media keys

    fn sync_media(&mut self) {
        if !self.media_tried {
            let hwnd = backend::HWND.load(std::sync::atomic::Ordering::Relaxed);
            if hwnd == 0 {
                return;
            }
            self.media_tried = true;
            self.media = crate::media::Media::new(hwnd, self.tx.clone(), self.wake.clone());
        }
        let Some(media) = &mut self.media else { return };
        let Some(n) = &self.now else {
            media.sync(None, false, 0.0, 0.0);
            return;
        };
        let (playing, t, d) = self.player.as_ref().map_or((false, 0.0, 0.0), |p| p.snapshot(|s| (!s.paused && !s.loading, s.time, s.duration)));
        // (a live stream has no length; its clock would only confuse)
        let (t, d) = if n.live { (0.0, 0.0) } else { (t, d) };
        media.sync(Some((n.key(), &n.title, &n.user.name, n.thumb.split('#').next().unwrap_or(""))), playing && !n.live, t, d);
    }

    fn media_press(&mut self, press: crate::media::Press) {
        use crate::media::Press;
        if self.now.is_none() {
            return;
        }
        match press {
            Press::Next => self.act(Act::GoLive),
            Press::Previous => self.seek(0.0),
            Press::SeekTo(t) => self.seek(t),
            Press::SeekBy(d) => self.seek_by(d),
            Press::Toggle => self.toggle_pause(),
            Press::Play => self.set_paused(false),
            Press::Pause => self.set_paused(true),
        }
    }

    fn set_paused(&mut self, on: bool) {
        if self.player.as_ref().is_some_and(|p| p.snapshot(|s| s.paused) != on) {
            self.toggle_pause();
        }
    }

    /// Pauses or plays. A live stream paused for long goes on at its live edge, as on Twitch.
    pub fn toggle_pause(&mut self) {
        let Some(p) = &self.player else { return };
        let (paused, behind, eof) = p.snapshot(|s| (s.paused, s.cache_end - s.time, s.eof));
        let live = self.now.as_ref().is_some_and(|n| matches!(n.source, Source::Live(_)));
        if eof && !live {
            p.seek_to(0.0);
            p.set("pause", json!(false));
            return;
        }
        if paused && live && (behind > 25.0 || eof) {
            self.load_source(0.0);
            return;
        }
        p.toggle_pause();
    }

    // ------------------------------------------------------------------ keyboard

    fn keys(&mut self) {
        let ctx = self.ctx.clone();
        // a text box has the keys; an open menu needs Escape to close itself
        if ctx.egui_wants_keyboard_input() || egui::Popup::is_any_open(&ctx) {
            return;
        }
        let pressed = |k: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, k));
        let ctrl = |k: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, k));
        let alt = |k: Key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, k));
        if pressed(Key::Questionmark) || pressed(Key::F1) {
            self.shortcuts = !self.shortcuts;
            return;
        }
        if (self.shortcuts || self.drawer) && pressed(Key::Escape) {
            (self.shortcuts, self.drawer) = (false, false);
            return;
        }
        if alt(Key::ArrowLeft) || pressed(Key::Backspace) || ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1)) {
            self.go_back();
            return;
        }
        if alt(Key::ArrowRight) || ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2)) {
            self.go_forward();
            return;
        }
        if ctrl(Key::L) || ctrl(Key::K) || pressed(Key::Slash) {
            self.search_focus = true;
            return;
        }
        if !matches!(self.page, Page::Watch) && pressed(Key::Home) {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("scroll-top"), true));
        }
        // a recording: Home goes back to its start (like YouTube)
        if matches!(self.page, Page::Watch) && self.now.as_ref().is_some_and(|n| !n.live) && pressed(Key::Home) {
            self.seek(0.0);
        }
        if ctrl(Key::R) || pressed(Key::F5) {
            self.refresh();
        }
        if ctrl(Key::Comma) {
            self.go(Page::Settings);
        }
        if self.fullscreen && pressed(Key::Escape) {
            self.set_fullscreen(false);
        }
        if self.now.is_none() {
            return;
        }
        let watching = matches!(self.page, Page::Watch);
        if pressed(Key::Space) || pressed(Key::K) {
            self.toggle_pause();
        }
        for (k, dt) in [(Key::ArrowLeft, -10.0), (Key::ArrowRight, 10.0), (Key::J, -30.0), (Key::L, 30.0)] {
            if pressed(k) {
                self.seek_by(dt);
            }
        }
        // like YouTube: 0 to 9 jump to that tenth of a recording; < and > change the speed
        if !self.now.as_ref().is_some_and(|n| n.live) {
            let digits = [Key::Num0, Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];
            if let Some(d) = digits.iter().position(|k| pressed(*k)) {
                if let Some(len) = self.player.as_ref().map(|p| p.snapshot(|s| s.duration)).filter(|l| *l > 0.0) {
                    self.seek(len * d as f64 / 10.0);
                }
            }
        }
        let typed = |c: &str| ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(t) if t == c)));
        if typed(">") {
            self.step_speed(true);
        }
        if typed("<") {
            self.step_speed(false);
        }
        if pressed(Key::M) {
            if let Some(p) = &self.player {
                p.toggle_mute();
            }
        }
        if pressed(Key::ArrowUp) {
            self.change_volume(5.0);
        }
        if pressed(Key::ArrowDown) {
            self.change_volume(-5.0);
        }
        if watching && pressed(Key::F) {
            let on = !self.fullscreen;
            self.set_fullscreen(on);
        }
        if watching && pressed(Key::T) {
            self.settings.theater = !self.settings.theater;
            self.settings_dirty = true;
        }
        if watching && pressed(Key::C) {
            self.settings.chat_open = !self.settings.chat_open;
            self.settings_dirty = true;
        }
        if pressed(Key::P) {
            if self.popout.is_some() { self.pop_in() } else { self.pop_out() }
        }
        if pressed(Key::I) {
            if watching {
                self.settings.miniplayer = true;
                self.go_back();
            } else {
                self.go(Page::Watch);
            }
        }
    }

    // ------------------------------------------------------------------ every frame

    fn tick(&mut self) {
        self.popout_tick();
        if let Some(p) = &mut self.player {
            p.trim_memory();
        }
        if auth::take_expired() {
            self.me = Load::default();
            self.toast("Twitch signed you out. Sign in again in Settings, Account.");
        }
        self.live_tick();
        self.downloads_tick();
        self.chat_tick();
        if self.now.as_ref().is_some_and(|n| n.last_save.elapsed() > Duration::from_secs(5)) {
            self.save_position();
            if let Some(n) = &mut self.now {
                n.last_save = Instant::now();
            }
        }
        if self.last_save.elapsed() > Duration::from_secs(2) {
            self.flush();
            self.last_save = Instant::now();
        }
        if self.settings_dirty || self.lib_dirty {
            self.ctx.request_repaint_after(Duration::from_secs(2));
        }
        // mouse movement (full screen's controls hide without it)
        if let Some(p) = self.ctx.input(|i| i.pointer.latest_pos()) {
            if p != self.last_mouse {
                self.last_mouse = p;
                self.mouse_moved = Instant::now();
            }
        }
    }

    /// Keeps a live stream going: its title and viewers, ad breaks, and opening it again when
    /// it stands still.
    fn live_tick(&mut self) {
        let Some(n) = self.now.as_mut().filter(|n| n.live) else { return };
        let Some(p) = &self.player else { return };
        self.ctx.request_repaint_after(Duration::from_secs(1));
        if n.refreshed.elapsed() > Duration::from_secs(45) {
            n.refreshed = Instant::now();
            let login = n.user.login.clone();
            spawn(&self.tx, &self.wake, move || Msg::Refresh(login.clone(), tw::users(&[login]).ok().and_then(|mut v| v.pop()).and_then(|u| u.1)));
        }
        let (eof, t, stalled, paused, failed) = p.snapshot(|s| (s.eof, s.time, s.stalled, s.paused, s.error.is_some()));
        if n.behind() {
            // the recording was opened as it was then: go on with what was streamed since
            if eof {
                if n.uptime() - t > 60.0 {
                    self.load_source(t);
                } else {
                    self.act(Act::GoLive);
                }
            }
            return;
        }
        let st = hls::status();
        if st.breaks > self.status.breaks {
            self.settings.ads_blocked += u64::from(st.breaks - self.status.breaks);
            self.settings_dirty = true;
        }
        self.status = st;
        if self.status.ended || failed || paused {
            return;
        }
        // standing still, though Twitch has more: open it again
        let stuck = stalled.is_some_and(|s| s.elapsed() > Duration::from_secs(12)) || eof;
        if stuck && !self.status.waiting && n.retried.is_none_or(|r| r.elapsed() > Duration::from_secs(20)) {
            n.retried = Some(Instant::now());
            self.load_source(0.0);
        }
    }

    /// About how far behind the broadcast playback is (seconds), for a live stream.
    pub fn latency(&self) -> Option<f64> {
        if self.status.edge == 0 || self.now.as_ref().is_none_or(Now::behind) {
            return None;
        }
        let (buffered, going) = self.player.as_ref()?.snapshot(|s| (s.cache_end - s.time, !s.loading && s.time > 0.0));
        // (pieces are listed before they're broadcast; what's just been filmed takes a moment
        // to get here)
        let newest = ((chrono::Utc::now().timestamp_millis() - self.status.edge) as f64 / 1000.0).max(1.5);
        let d = newest + buffered.max(0.0);
        (going && (0.0..3600.0).contains(&d)).then_some(d)
    }

    pub fn search_focus_active(&self) -> bool {
        self.ctx.memory(|m| m.has_focus(egui::Id::new("search-box")))
    }

    fn flush(&mut self) {
        if std::mem::take(&mut self.settings_dirty) {
            store::save_settings(&self.settings);
        }
        if std::mem::take(&mut self.lib_dirty) {
            store::save_library(&self.lib);
        }
    }

    /// The pop-out window: its buttons, and what its bar shows.
    fn popout_tick(&mut self) {
        use crate::popout::Event;
        for e in crate::popout::take_events() {
            match e {
                Event::Back => {
                    self.act(Act::PopIn);
                    let main = backend::HWND.load(std::sync::atomic::Ordering::Relaxed);
                    unsafe {
                        use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};
                        if IsIconic(main as _) != 0 {
                            ShowWindow(main as _, SW_RESTORE);
                        }
                        SetForegroundWindow(main as _);
                    }
                }
                Event::Close => self.close_video(),
                Event::TogglePause => self.toggle_pause(),
                Event::Seek(part) => {
                    let d = self.popout_info().map_or(0.0, |i| i.duration);
                    self.seek(part as f64 * d);
                }
                Event::SeekBy(dt) => self.seek_by(dt),
                Event::Mute => {
                    if let Some(p) = &self.player {
                        p.toggle_mute();
                    }
                }
                Event::Volume(v) => self.set_volume(v as f64 * 100.0),
                Event::VolumeBy(d) => self.change_volume(d),
                Event::Moved(r) => {
                    self.settings.popout_rect = Some(r);
                    self.settings_dirty = true;
                }
            }
        }
        if self.popout.is_none() {
            return;
        }
        let Some(info) = self.popout_info() else {
            self.pop_in();
            return;
        };
        if let Some(po) = &self.popout {
            po.set_info(info);
        }
    }
}

/// Where a channel goes among what a search found: the one with that name, then who's live
/// (each in Twitch's order).
fn search_rank(q: &str, u: &User, live: bool) -> (bool, bool) {
    let q = q.trim().to_lowercase();
    (u.login != q && u.name.to_lowercase() != q, !live)
}

fn update_live(n: &mut Now, s: Stream) {
    n.title = s.title;
    n.game = s.game;
    n.game_slug = s.game_slug;
    n.tags = s.tags;
    n.thumb = s.thumb;
    n.viewers = s.viewers;
    n.started = s.started;
    n.live_vod = s.vod;
    if !s.user.avatar.is_empty() {
        n.user = s.user;
    }
}

impl backend::App for App {
    fn logic(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle(m);
        }
        self.images.poll();
        self.sprites.poll();
        self.pal = theme::pal(ctx.global_style().visuals.dark_mode);
        self.tick();
        self.keys();
        self.ensure_loaded();
        self.sync_media();
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        self.draw(ui);
    }

    fn on_exit(&mut self) {
        // (full screen covers the monitor: the size before it was saved last time)
        if !self.fullscreen && std::env::var_os("UI_TEST_POS").is_none() {
            crate::frame::save_placement(backend::HWND.load(std::sync::atomic::Ordering::Relaxed));
        }
        self.save_position();
        self.downloads_stop();
        self.flush();
        self.player = None;
    }

    fn overlays(&mut self) -> Vec<egui::Rect> {
        let mut v = std::mem::take(&mut self.overlay_rects);
        // last, so mpv draws it over the bars
        v.extend(self.seek_tip.take());
        v
    }

    fn overlay_pixels(&mut self, parts: Vec<([i32; 4], Vec<u8>)>) {
        let [ox, oy] = self.overlay_origin;
        if let Some(pl) = &mut self.player {
            pl.set_overlays(parts.into_iter().map(|([x, y, w, h], px)| ([x - ox, y - oy, w, h], px)).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn found_channels_by_name_then_live() {
        let u = |l: &str| User { login: l.into(), name: l.to_uppercase(), ..Default::default() };
        let mut v = [(u("marioa"), false), (u("mariob"), true), (u("mario"), false), (u("marioc"), true)];
        v.sort_by_key(|(u, live)| search_rank("Mario", u, *live));
        assert_eq!(v.iter().map(|x| x.0.login.as_str()).collect::<Vec<_>>(), ["mario", "mariob", "marioc", "marioa"]);
    }
}
