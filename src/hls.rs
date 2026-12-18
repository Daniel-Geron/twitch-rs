//! The streams, and the ad blocker.
//!
//! Twitch stitches ads into the live playlist itself, so a player that opens Twitch's URL
//! plays them. mpv never sees that URL: it plays a playlist from this module's tiny server
//! (127.0.0.1 only, behind a random path), which holds nothing but pieces of the broadcast.
//! When Twitch's playlist turns to ads, the same moments of the broadcast are taken from
//! another of Twitch's player types (embed, pop-out, …), which often isn't in an ad break;
//! the pieces are the same video with the same clock, so playback carries on without a cut.
//! When every one of them shows ads, the ads are left out and playback waits for the stream.

use crate::tw;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// The players asked for ad-free pieces: (type, platform).
const BACKUPS: [(&str, &str); 5] = [("embed", "web"), ("popout", "web"), ("frontpage", "web"), ("picture-by-picture", "web"), ("autoplay", "android")];
/// How many pieces of the broadcast our playlist lists.
const KEEP: usize = 12;

#[derive(Clone, Debug, PartialEq)]
pub struct Variant {
    /// "1080p60"
    pub name: String,
    pub height: u32,
    pub fps: u32,
    pub kbps: u32,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Seg {
    url: String,
    /// when it was broadcast (ms)
    at: i64,
    ms: i64,
    /// the header piece of fragmented MP4 streams
    map: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
struct Playlist {
    segs: Vec<Seg>,
    /// the pieces Twitch announces before they're complete (low latency)
    soon: Vec<Seg>,
    /// how much of it is ads
    ad_ms: i64,
    /// it ends in an ad, not the broadcast
    ends_in_ad: bool,
    ended: bool,
}

/// The value of `key` in a tag's attribute list (values in quotes may hold commas).
fn attr<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = line.split_once(':')?.1;
    while !rest.is_empty() {
        let (k, v) = rest.split_once('=')?;
        let (val, after) = if let Some(q) = v.strip_prefix('"') {
            let (a, b) = q.split_once('"')?;
            (a, b.strip_prefix(',').unwrap_or(b))
        } else {
            v.split_once(',').unwrap_or((v, ""))
        };
        if k.trim() == key {
            return Some(val);
        }
        rest = after;
    }
    None
}

fn parse_master(text: &str) -> Vec<Variant> {
    let mut out = vec![];
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if !l.starts_with("#EXT-X-STREAM-INF:") {
            continue;
        }
        let Some(url) = lines.next().filter(|u| u.starts_with("https://")) else { continue };
        let height = attr(l, "RESOLUTION").and_then(|r| r.split_once('x')).and_then(|r| r.1.parse().ok()).unwrap_or(0);
        let fps = attr(l, "FRAME-RATE").and_then(|f| f.parse::<f64>().ok()).unwrap_or(0.0).round() as u32;
        let kbps = attr(l, "BANDWIDTH").and_then(|b| b.parse::<u32>().ok()).unwrap_or(0) / 1000;
        let name = match (height, fps) {
            (0, _) => "Audio only".to_string(),
            (h, 31..) => format!("{h}p{fps}"),
            (h, _) => format!("{h}p"),
        };
        out.push(Variant { name, height, fps, kbps, url: url.to_string() });
    }
    out.sort_by_key(|v| std::cmp::Reverse((v.height, v.fps, v.kbps)));
    out
}

/// The quality setting that means "audio only".
pub const AUDIO: u32 = 1;

/// The variant for a quality setting: the best no taller than `max` (0: the best there is).
pub fn pick(vars: &[Variant], max: u32) -> Option<&Variant> {
    match max {
        0 => vars.first(),
        AUDIO => vars.iter().find(|v| v.height == 0).or(vars.last()),
        m => vars.iter().find(|v| v.height > 0 && v.height <= m).or_else(|| vars.iter().rfind(|v| v.height > 0)).or(vars.first()),
    }
}

fn parse_media(text: &str) -> Playlist {
    let mut p = Playlist::default();
    let (mut at, mut next_at, mut ms) = (None::<i64>, 0i64, 0i64);
    let (mut title, mut map) = (String::new(), None::<String>);
    // ad breaks as Twitch marks them: (from, to) in ms
    let mut breaks: Vec<(i64, i64)> = vec![];
    let date = |s: &str| chrono::DateTime::parse_from_rfc3339(s).map(|t| t.timestamp_millis()).ok();
    for l in text.lines() {
        if let Some(v) = l.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            at = date(v);
        } else if l.starts_with("#EXT-X-DATERANGE:") {
            if ["CLASS", "ID"].iter().any(|k| attr(l, k).is_some_and(|v| v.contains("stitched-ad"))) {
                if let Some(from) = attr(l, "START-DATE").and_then(date) {
                    let secs = attr(l, "DURATION").and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0);
                    breaks.push((from, from + (secs * 1000.0) as i64));
                }
            }
        } else if let Some(v) = l.strip_prefix("#EXTINF:") {
            let (d, t) = v.split_once(',').unwrap_or((v, ""));
            ms = (d.parse::<f64>().unwrap_or(2.0) * 1000.0) as i64;
            title = t.trim().to_string();
        } else if l.starts_with("#EXT-X-MAP:") {
            map = attr(l, "URI").map(str::to_string);
        } else if l.starts_with("#EXT-X-ENDLIST") {
            p.ended = true;
        } else if let Some(u) = l.strip_prefix("#EXT-X-TWITCH-PREFETCH:") {
            p.soon.push(Seg { url: u.to_string(), at: next_at, ms: ms.max(1000), map: map.clone() });
            next_at += ms.max(1000);
        } else if l.starts_with("https://") {
            let a = at.take().unwrap_or(next_at);
            next_at = a + ms;
            // the broadcast's pieces are titled "live"; ads have another title, or none inside
            // a marked break
            let mid = a + ms / 2;
            let ad = title != "live" && (!title.is_empty() || breaks.iter().any(|b| mid >= b.0 && mid < b.1));
            p.ends_in_ad = ad;
            if ad {
                p.ad_ms += ms;
            } else {
                p.segs.push(Seg { url: l.to_string(), at: a, ms, map: map.clone() });
            }
        }
    }
    if p.ends_in_ad {
        p.soon.clear(); // more of the ad
    }
    p
}

// ------------------------------------------------------------------ live

struct Live {
    login: String,
    /// wanted height (as in [`pick`])
    quality: u32,
    low_latency: bool,
    block: bool,
    url: String,
    segs: VecDeque<Seg>,
    /// the first of `segs`' number
    seq: u64,
    fetched: Option<Instant>,
    backup: Option<String>,
    backup_tried: Option<Instant>,
    failures: u32,
    ad_since: Option<Instant>,
    status: LiveStatus,
}

/// What the app shows about the live stream playing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveStatus {
    /// in an ad break right now
    pub ad: bool,
    /// in one with no ad-free copy to show: waiting it out
    pub waiting: bool,
    /// ad breaks blocked since the stream was opened
    pub breaks: u32,
    /// when the newest piece ends (unix ms), for the delay
    pub edge: i64,
    pub ended: bool,
}

struct Server {
    port: u16,
    secret: String,
}

type Shared<T> = Mutex<Option<(u64, T)>>;

static SERVER: OnceLock<Option<Server>> = OnceLock::new();
static LIVE: Shared<Arc<Mutex<Live>>> = Mutex::new(None);
static VOD: Shared<Arc<String>> = Mutex::new(None);
static STATUS: Mutex<Option<LiveStatus>> = Mutex::new(None);

fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    // seeded by the system's randomness
    std::collections::hash_map::RandomState::new().build_hasher().finish()
}

fn server() -> Result<&'static Server, String> {
    SERVER
        .get_or_init(|| {
            let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
            let port = l.local_addr().ok()?.port();
            let secret = format!("{:016x}{:016x}", random(), random());
            let s2 = secret.clone();
            std::thread::spawn(move || {
                for c in l.incoming().flatten() {
                    let secret = s2.clone();
                    std::thread::spawn(move || serve(c, &secret));
                }
            });
            Some(Server { port, secret })
        })
        .as_ref()
        .ok_or_else(|| "Couldn't open a local port for the player.".into())
}

fn serve(mut c: TcpStream, secret: &str) {
    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = vec![];
    let mut part = [0u8; 2048];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16_384 {
        match c.read(&mut part) {
            Ok(n) if n > 0 => buf.extend_from_slice(&part[..n]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let path = head.split_whitespace().nth(1).unwrap_or("");
    let body = path.strip_prefix('/').and_then(|p| p.strip_prefix(secret)).and_then(|p| p.strip_prefix('/')).and_then(answer);
    let (status, body) = match body {
        Some(b) => ("200 OK", b),
        None => ("404 Not Found", Arc::new(String::new())),
    };
    let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Type: application/vnd.apple.mpegurl\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    if !head.starts_with("HEAD") {
        let _ = c.write_all(body.as_bytes());
    }
}

fn answer(name: &str) -> Option<Arc<String>> {
    let (kind, id) = name.strip_suffix(".m3u8")?.split_once('-')?;
    let id: u64 = id.parse().ok()?;
    match kind {
        "live" => {
            let live = LIVE.lock().unwrap().as_ref().filter(|l| l.0 == id)?.1.clone();
            let mut l = live.lock().unwrap();
            l.refresh();
            if LIVE.lock().unwrap().as_ref().is_some_and(|l| l.0 == id) {
                *STATUS.lock().unwrap() = Some(l.status.clone());
            }
            Some(Arc::new(l.playlist()))
        }
        "vod" => VOD.lock().unwrap().as_ref().filter(|v| v.0 == id).map(|v| v.1.clone()),
        _ => None,
    }
}

pub fn status() -> LiveStatus {
    STATUS.lock().unwrap().clone().unwrap_or_default()
}

/// Forgets the stream (closed).
pub fn close() {
    *LIVE.lock().unwrap() = None;
    *VOD.lock().unwrap() = None;
    *STATUS.lock().unwrap() = None;
}

/// testing only: `TW_TEST_HLS=http://127.0.0.1:port` takes the live playlists from there
/// (`/<player type>.m3u8`), to try the ad blocker on a made-up ad break.
fn test_source() -> Option<String> {
    std::env::var("TW_TEST_HLS").ok()
}

fn master(login: &str, player: &str, platform: &str, auth: bool) -> Result<Vec<Variant>, String> {
    if let Some(t) = test_source() {
        return Ok(vec![Variant { name: "test".into(), height: 720, fps: 30, kbps: 0, url: format!("{t}/{player}.m3u8") }]);
    }
    let (token, sig) = tw::live_token(login, player, platform, auth)?;
    let url = format!(
        "https://usher.ttvnw.net/api/channel/hls/{login}.m3u8?allow_source=true&allow_audio_only=true&fast_bread=true&p={}&player_backend=mediaplayer&playlist_include_framerate=true&supported_codecs=av1,h265,h264&platform={platform}&sig={}&token={}",
        random() % 10_000_000,
        tw::enc(&sig),
        tw::enc(&token)
    );
    let text = tw::get_text(&url).map_err(|e| match e.as_str() {
        "HTTP 404" => "This channel is offline.".to_string(),
        "HTTP 403" => "Twitch doesn't let you watch this stream (it may be for subscribers only).".into(),
        _ => e,
    })?;
    let v = parse_master(&text);
    if v.is_empty() { Err("Twitch sent no video.".into()) } else { Ok(v) }
}

fn fetch(url: &str) -> Result<Playlist, String> {
    tw::get_text(url).map(|t| parse_media(&t))
}

impl Live {
    fn add(&mut self, list: &[Seg]) {
        for s in list {
            // (the same moment from another playlist, or announced earlier, is the same piece)
            if self.segs.back().is_none_or(|l| s.at + s.ms / 2 > l.at + l.ms) {
                self.segs.push_back(s.clone());
            }
        }
        while self.segs.len() > KEEP {
            self.segs.pop_front();
            self.seq += 1;
        }
    }

    fn refresh(&mut self) {
        if self.status.ended || self.fetched.is_some_and(|t| t.elapsed() < Duration::from_millis(600)) {
            return;
        }
        self.fetched = Some(Instant::now());
        match fetch(&self.url) {
            Ok(p) => {
                self.failures = 0;
                self.take(p);
            }
            Err(e) => {
                self.failures += 1;
                // Twitch takes the playlist away when the stream ends
                if e == "HTTP 404" && self.failures >= 3 {
                    self.status.ended = true;
                }
            }
        }
    }

    /// Adds what's new in Twitch's playlist to ours, ads left out.
    fn take(&mut self, p: Playlist) {
        self.status.ended = p.ended;
        if !self.block && p.ad_ms > 0 {
            // (blocking is off: Twitch's own URL plays instead, see `open_live`)
            return;
        }
        if p.ad_ms == 0 {
            self.backup = None;
        }
        if p.ends_in_ad && !self.status.ad {
            self.status.breaks += 1;
            self.ad_since = Some(Instant::now());
        }
        self.status.ad = p.ends_in_ad;
        let newest = self.segs.back().map(|s| s.at);
        let (mut all, mut soon) = (p.segs, p.soon);
        // (also right after the break, for a moment Twitch's playlist may be missing)
        let backup = if p.ends_in_ad || self.backup.is_some() { self.backup() } else { None };
        if let Some(b) = &backup {
            all.extend(b.segs.iter().cloned());
            if p.ends_in_ad {
                soon = b.soon.clone();
            }
        }
        all.sort_by_key(|s| s.at);
        self.add(&all);
        if self.low_latency {
            self.add(&soon);
        }
        let stuck = self.status.ad && backup.is_none() && self.segs.back().map(|s| s.at) == newest;
        // (what's buffered plays on for a few seconds first)
        self.status.waiting = stuck && (newest.is_none() || self.ad_since.is_some_and(|t| t.elapsed() > Duration::from_secs(4)));
        if let Some(s) = self.segs.back() {
            self.status.edge = s.at + s.ms;
        }
    }

    /// An ad-free playlist of the same stream, from another player type.
    fn backup(&mut self) -> Option<Playlist> {
        let clean = |p: &Playlist| !p.ends_in_ad && !p.segs.is_empty();
        if let Some(u) = &self.backup {
            if let Some(p) = fetch(u).ok().filter(clean) {
                return Some(p);
            }
            self.backup = None;
            self.backup_tried = None;
        }
        if self.backup_tried.is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return None;
        }
        self.backup_tried = Some(Instant::now());
        // all at once: playback only has a few seconds in hand
        let asked: Vec<_> = BACKUPS
            .iter()
            .map(|(player, platform)| {
                let (login, q) = (self.login.clone(), self.quality);
                std::thread::spawn(move || {
                    let vars = master(&login, player, platform, false).ok()?;
                    let v = pick(&vars, q)?.clone();
                    let p = fetch(&v.url).ok()?;
                    (!p.ends_in_ad && !p.segs.is_empty()).then_some((v, p))
                })
            })
            .collect();
        let found: Vec<(Variant, Playlist)> = asked.into_iter().filter_map(|t| t.join().ok().flatten()).collect();
        // (the first of the best, as `BACKUPS` is in order of preference)
        let best = found.iter().map(|(v, _)| v.height).max()?;
        let (v, p) = found.into_iter().find(|(v, _)| v.height == best)?;
        self.backup = Some(v.url);
        Some(p)
    }

    fn playlist(&self) -> String {
        let target = self.segs.iter().map(|s| (s.ms + 999) / 1000).max().unwrap_or(2);
        let mut o = format!("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:{target}\n#EXT-X-MEDIA-SEQUENCE:{}\n", self.seq);
        let mut map: &Option<String> = &None;
        for s in &self.segs {
            if s.map != *map {
                if let Some(m) = &s.map {
                    o.push_str(&format!("#EXT-X-MAP:URI=\"{m}\"\n"));
                }
                map = &s.map;
            }
            o.push_str(&format!("#EXTINF:{:.3},live\n{}\n", s.ms as f64 / 1000.0, s.url));
        }
        if self.status.ended {
            o.push_str("#EXT-X-ENDLIST\n");
        }
        o
    }
}

/// A stream ready for mpv.
#[derive(Clone, Debug)]
pub struct Opened {
    pub url: String,
    pub variants: Vec<Variant>,
    pub playing: String,
    /// seconds, when known (recordings)
    pub secs: f64,
}

pub fn open_live(login: &str, quality: u32, low_latency: bool, block: bool) -> Result<Opened, String> {
    if !tw::is_login(login) {
        return Err("That's not a channel name.".into());
    }
    let variants = master(login, "site", "web", true)?;
    let v = pick(&variants, quality).cloned().ok_or("Twitch sent no video.")?;
    if !block {
        close();
        return Ok(Opened { url: v.url, variants, playing: v.name, secs: 0.0 });
    }
    let srv = server()?;
    let mut live = Live {
        login: login.to_string(),
        quality,
        low_latency,
        block,
        url: v.url.clone(),
        segs: VecDeque::new(),
        seq: 0,
        fetched: None,
        backup: None,
        backup_tried: None,
        failures: 0,
        ad_since: None,
        status: LiveStatus::default(),
    };
    live.refresh();
    let id = random() >> 1;
    let mut slot = LIVE.lock().unwrap();
    *STATUS.lock().unwrap() = Some(live.status.clone());
    *slot = Some((id, Arc::new(Mutex::new(live))));
    Ok(Opened { url: format!("http://127.0.0.1:{}/{}/live-{id}.m3u8", srv.port, srv.secret), variants, playing: v.name, secs: 0.0 })
}

/// A recording. One still being streamed is opened as it is now, with an end, so it can be
/// sought in (the app opens it again when playback gets there).
pub fn open_vod(id: &str, quality: u32) -> Result<Opened, String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Err("That's not a video.".into());
    }
    let srv = server()?;
    let (variants, v, text) = whole_vod(id, &|vars| pick(vars, quality))?;
    let (list, secs) = finished(&text, &v.url);
    let n = random() >> 1;
    *VOD.lock().unwrap() = Some((n, Arc::new(list)));
    Ok(Opened { url: format!("http://127.0.0.1:{}/{}/vod-{n}.m3u8", srv.port, srv.secret), variants, playing: v.name, secs })
}

/// The qualities of a recording, for saving it.
pub fn qualities(id: &str) -> Result<Vec<Variant>, String> {
    vod_master(id, true)
}

/// A piece of a recording, as it's saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub url: String,
    pub secs: f64,
    /// the header piece of fragmented MP4 recordings
    pub map: Option<String>,
}

/// All of a recording's pieces in one quality (by name; the best if it's not there).
pub fn pieces(id: &str, quality: &str) -> Result<Vec<Piece>, String> {
    let (_, v, text) = whole_vod(id, &|vars| vars.iter().find(|v| v.name == quality).or(vars.first()))?;
    Ok(list_pieces(&finished(&text, &v.url).0))
}

fn list_pieces(list: &str) -> Vec<Piece> {
    let (mut out, mut secs, mut map) = (vec![], 0.0, None);
    for l in list.lines() {
        if let Some(v) = l.strip_prefix("#EXTINF:") {
            secs = v.split(',').next().and_then(|d| d.parse().ok()).unwrap_or(0.0);
        } else if l.starts_with("#EXT-X-MAP:") {
            map = attr(l, "URI").map(str::to_string);
        } else if l.starts_with("https://") {
            out.push(Piece { url: l.to_string(), secs, map: map.clone() });
        }
    }
    out
}

type Choose<'a> = &'a dyn Fn(&[Variant]) -> Option<&Variant>;

/// The qualities of a recording, the one chosen, and its playlist, without ads in between.
fn whole_vod(id: &str, choose: Choose) -> Result<(Vec<Variant>, Variant, String), String> {
    let mut got = vod_playlist(id, choose, true)?;
    if in_pieces(&got.2) {
        got = vod_playlist(id, choose, false)?;
        if in_pieces(&got.2) {
            return Err("Twitch only sends this video with ads right now. Try again in a moment.".into());
        }
    }
    Ok(got)
}

fn vod_playlist(id: &str, choose: Choose, auth: bool) -> Result<(Vec<Variant>, Variant, String), String> {
    let variants = vod_master(id, auth)?;
    let v = choose(&variants).cloned().ok_or("Twitch sent no video.")?;
    let list = tw::get_text(&v.url)?;
    Ok((variants, v, list))
}

fn vod_master(id: &str, auth: bool) -> Result<Vec<Variant>, String> {
    let (token, sig) = tw::vod_token(id, auth)?;
    let url = format!("https://usher.ttvnw.net/vod/{id}.m3u8?allow_source=true&allow_audio_only=true&player_backend=mediaplayer&playlist_include_framerate=true&supported_codecs=av1,h265,h264&sig={}&token={}", tw::enc(&sig), tw::enc(&token));
    let text = tw::get_text(&url).map_err(|e| match e.as_str() {
        "HTTP 403" => "This video is for subscribers only.".to_string(),
        "HTTP 404" => "This video is gone.".into(),
        _ => e,
    })?;
    Ok(parse_master(&text))
}

/// Whether Twitch hands the recording out half a minute at a time, to put ads in between,
/// instead of whole.
fn in_pieces(list: &str) -> bool {
    list.lines().any(|l| l.starts_with("#EXT-X-IVS-TOTALDURATION") || (l.starts_with("#EXT-X-DATERANGE") && (l.contains("twitch-session") || l.contains("stitched-ad"))))
}

/// A recording's playlist with full URLs and an end, and its length. Pieces muted for
/// copyright are listed under a name that's refused; their muted copies play.
fn finished(text: &str, url: &str) -> (String, f64) {
    let base = url.rsplit_once('/').map_or("", |b| b.0);
    let full = |u: &str| if u.starts_with("https://") { u.to_string() } else { format!("{base}/{}", u.replace("-unmuted", "-muted")) };
    let mut out = String::with_capacity(text.len() * 4);
    let mut secs = 0.0;
    for l in text.lines() {
        if ["#EXT-X-PLAYLIST-TYPE", "#EXT-X-ENDLIST", "#EXT-X-TWITCH", "#ID3"].iter().any(|t| l.starts_with(t)) {
            continue;
        }
        if l.starts_with("#EXT-X-MAP:") {
            out.push_str(&format!("#EXT-X-MAP:URI=\"{}\"", full(attr(l, "URI").unwrap_or(""))));
        } else if l.starts_with('#') || l.is_empty() {
            if let Some(v) = l.strip_prefix("#EXTINF:") {
                secs += v.split(',').next().and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0);
            }
            out.push_str(l);
        } else {
            out.push_str(&full(l));
        }
        out.push('\n');
    }
    out.push_str("#EXT-X-ENDLIST\n");
    (out, secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(parts: &[(i64, &str)], prefetch: bool) -> String {
        let mut t = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-MEDIA-SEQUENCE:1\n".to_string();
        if parts.iter().any(|p| p.1 != "live") {
            t += "#EXT-X-DATERANGE:ID=\"stitched-ad-1\",CLASS=\"twitch-stitched-ad\",START-DATE=\"1970-01-01T00:00:04.000Z\",DURATION=4.0,X-TV-TWITCH-AD-URL=\"a,b\"\n";
        }
        for (s, title) in parts {
            let d = chrono::DateTime::from_timestamp(*s, 0).unwrap().to_rfc3339();
            t += &format!("#EXT-X-PROGRAM-DATE-TIME:{d}\n#EXTINF:2.000,{title}\nhttps://x/{title}{s}.ts\n");
        }
        if prefetch {
            t += "#EXT-X-TWITCH-PREFETCH:https://x/soon.ts\n";
        }
        t
    }

    /// (no backups: "just tried")
    fn live() -> Live {
        Live { login: "x".into(), quality: 0, low_latency: true, block: true, url: String::new(), segs: VecDeque::new(), seq: 0, fetched: None, backup: None, backup_tried: Some(Instant::now()), failures: 0, ad_since: None, status: Default::default() }
    }

    fn times(l: &Live) -> Vec<i64> {
        l.segs.iter().map(|s| s.at).collect()
    }

    #[test]
    fn recordings_in_pieces() {
        assert!(in_pieces("#EXTM3U\n#EXT-X-TWITCH-TOTAL-SECS:30.000\n#EXT-X-IVS-TOTALDURATION:20427.901\n#EXTINF:10.000,live\nhttps://x/1\n"));
        assert!(in_pieces("#EXTM3U\n#EXT-X-DATERANGE:ID=\"playlist-session-1\",CLASS=\"twitch-session\"\n"));
        assert!(!in_pieces("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXT-X-TWITCH-TOTAL-SECS:20427.901\n#EXTINF:10.000,\n0.ts\n#EXT-X-ENDLIST\n"));
    }

    /// With the sign-in saved by the app: recordings come whole.
    #[test]
    #[ignore]
    fn whole_recordings() {
        crate::auth::load();
        let _ = crate::tw::me(); // (as in the app, where the device id exists by then)
        for id in std::env::var("TW_VODS").unwrap().split(',') {
            let o = open_vod(id, 0).unwrap();
            println!("{id}: {:.0} s, {}", o.secs, o.playing);
            assert!(o.secs > 60.0);
        }
    }

    #[test]
    fn ads_are_left_out() {
        let p = parse_media(&media(&[(0, "live"), (2, "live"), (4, "Amazon|1"), (6, "Amazon|1")], true));
        assert_eq!((p.segs.len(), p.ad_ms), (2, 4000));
        assert!(p.ends_in_ad && p.soon.is_empty(), "what's announced during an ad is more of it");
        let mut l = live();
        l.take(p);
        assert!(l.status.ad && !l.playlist().contains("Amazon"));
        // the break is over: the stream goes on after it
        l.take(parse_media(&media(&[(4, "Amazon|1"), (6, "Amazon|1"), (8, "live")], true)));
        assert!(!l.status.ad && !l.status.waiting);
        assert_eq!(times(&l), [0, 2000, 8000, 10_000]);
        assert_eq!(l.status.breaks, 1);
    }

    #[test]
    fn an_ad_before_the_stream_waits() {
        let mut l = live();
        l.take(parse_media(&media(&[(4, "Amazon|1"), (6, "Amazon|1")], true)));
        assert!(l.status.waiting && l.segs.is_empty());
    }

    #[test]
    fn untitled_pieces_inside_a_marked_break_are_ads() {
        let t = media(&[(2, "live"), (4, "Amazon|1")], false).replace(",Amazon|1\n", ",\n");
        assert_eq!(parse_media(&t).segs.len(), 1);
    }

    #[test]
    fn the_same_moment_is_listed_once() {
        let mut l = live();
        l.take(parse_media(&media(&[(0, "live"), (2, "live")], true)));
        assert_eq!(times(&l), [0, 2000, 4000], "with the announced piece");
        // that piece, now complete, under another URL
        l.take(parse_media(&media(&[(2, "live"), (4, "live"), (6, "live")], false)));
        assert_eq!(times(&l), [0, 2000, 4000, 6000]);
        for s in 4..30 {
            l.take(parse_media(&media(&[(s * 2, "live")], false)));
        }
        assert_eq!((l.segs.len(), l.seq), (KEEP, 30 - KEEP as u64));
    }

    #[test]
    fn attributes_with_commas_in_quotes() {
        let l = "#EXT-X-STREAM-INF:BANDWIDTH=8362992,CODECS=\"avc1.64002A,mp4a.40.2\",RESOLUTION=1920x1080,VIDEO=\"chunked\",FRAME-RATE=60.000";
        assert_eq!(attr(l, "RESOLUTION"), Some("1920x1080"));
        assert_eq!(attr(l, "CODECS"), Some("avc1.64002A,mp4a.40.2"));
        let v = parse_master(&format!("{l}\nhttps://a\n#EXT-X-STREAM-INF:BANDWIDTH=1,VIDEO=\"audio_only\"\nhttps://b\n"));
        assert_eq!(v[0].name, "1080p60");
        assert_eq!(pick(&v, 720).unwrap().name, "1080p60");
        assert_eq!(pick(&v, AUDIO).unwrap().name, "Audio only");
    }

    #[test]
    fn recordings_get_an_end() {
        let (t, secs) = finished("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:10.000,\n0.ts\n#EXTINF:9.5,\n1-unmuted.ts\n", "https://c/d/index-dvr.m3u8");
        assert_eq!(secs, 19.5);
        assert!(t.contains("https://c/d/0.ts\n") && t.contains("https://c/d/1-muted.ts\n") && t.ends_with("#EXT-X-ENDLIST\n"));
    }

    /// Opens a real stream like the player does: `cargo test -- --ignored a_real_stream --nocapture`
    #[test]
    #[ignore]
    fn a_real_stream() {
        let login = std::env::var("TW_LOGIN").unwrap_or_else(|_| tw::browse().unwrap().0[0].user.login.clone());
        let o = open_live(&login, 0, true, true).unwrap();
        println!("{login}: {:?} playing {}", o.variants.iter().map(|v| &v.name).collect::<Vec<_>>(), o.playing);
        let name = o.url.rsplit('/').next().unwrap().to_string();
        for _ in 0..4 {
            let list = answer(&name).unwrap();
            let s = status();
            println!("{} pieces, edge {} ms ago, {s:?}", list.matches("#EXTINF").count(), chrono::Utc::now().timestamp_millis() - s.edge);
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}
