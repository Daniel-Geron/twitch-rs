//! Saving recordings and clips.
//!
//! A recording is thousands of short pieces. A few are fetched at a time and handed on in
//! order, straight into ffmpeg, which puts them in an MP4 as they are (nothing is encoded
//! again), so even an 18 GB broadcast takes little memory and no second copy on the disk.
//! Without ffmpeg the pieces are joined into a .ts file, which mpv and VLC play too.

use crate::{hls, tools, tw};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Pieces fetched at once, and how many may wait to be written (1080p60: about 8 MB each).
const AT_ONCE: usize = 3;
const AHEAD: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Video(tw::Video),
    Clip(tw::Clip),
}

impl Item {
    pub fn title(&self) -> &str {
        match self {
            Item::Video(v) => &v.title,
            Item::Clip(c) => &c.title,
        }
    }

    pub fn user(&self) -> &tw::User {
        match self {
            Item::Video(v) => &v.user,
            Item::Clip(c) => &c.user,
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Item::Video(v) => &v.id,
            Item::Clip(c) => &c.slug,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    pub name: String,
    pub height: u32,
    /// 0: not known (clips)
    pub kbps: u32,
}

/// What an item can be saved as, best first.
pub fn qualities(item: &Item) -> Result<Vec<Quality>, String> {
    let mut q: Vec<Quality> = match item {
        Item::Video(v) => hls::qualities(&v.id)?.into_iter().map(|v| Quality { name: v.name, height: v.height, kbps: v.kbps }).collect(),
        Item::Clip(c) => tw::clip_files(&c.slug)?.into_iter().map(|f| Quality { name: clip_name(f.0, f.1), height: f.0, kbps: 0 }).collect(),
    };
    let mut seen = std::collections::HashSet::new();
    q.retain(|v| seen.insert(v.name.clone()));
    Ok(q)
}

fn clip_name(height: u32, fps: u32) -> String {
    if fps > 30 { format!("{height}p{fps}") } else { format!("{height}p") }
}

#[derive(Default)]
pub struct State {
    cancel: AtomicBool,
    /// it's its turn (recordings are saved one after another)
    pub started: AtomicBool,
    begun: Mutex<Option<Instant>>,
    pub bytes: AtomicU64,
    /// of 10000
    pub part: AtomicU64,
    pub outcome: Mutex<Option<Result<PathBuf, String>>>,
}

impl State {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    pub fn running(&self) -> bool {
        self.outcome.lock().unwrap().is_none()
    }

    fn begin(&self) {
        self.started.store(true, Relaxed);
        *self.begun.lock().unwrap() = Some(Instant::now());
    }

    pub fn begun(&self) -> Option<Instant> {
        *self.begun.lock().unwrap()
    }

    pub fn progress(&self) -> f32 {
        self.part.load(Relaxed) as f32 / 10000.0
    }
}

pub struct Job {
    pub item: Item,
    pub quality: Quality,
    /// seconds; `None`: to the end
    pub from: f64,
    pub to: Option<f64>,
    pub state: Arc<State>,
    /// the app was told about its end
    pub told: bool,
}

const CANCELLED: &str = "Cancelled";

pub fn start(item: Item, quality: Quality, from: f64, to: Option<f64>, dir: PathBuf, wake: impl Fn() + Send + 'static) -> Job {
    let state = Arc::new(State::default());
    let job = Job { item: item.clone(), quality: quality.clone(), from, to, state: state.clone(), told: false };
    std::thread::spawn(move || {
        let r = match &item {
            Item::Video(v) => one_at_a_time(&state).and_then(|_turn| video(v, &quality, from, to, &dir, &state, &wake)),
            Item::Clip(c) => clip(c, &quality, &dir, &state, &wake),
        };
        *state.outcome.lock().unwrap() = Some(r);
        wake();
    });
    job
}

fn one_at_a_time(st: &State) -> Result<std::sync::MutexGuard<'static, ()>, String> {
    static TURN: Mutex<()> = Mutex::new(());
    loop {
        if st.cancelled() {
            return Err(CANCELLED.into());
        }
        match TURN.try_lock() {
            Ok(g) => return Ok(g),
            Err(std::sync::TryLockError::Poisoned(g)) => return Ok(g.into_inner()),
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
}

/// Wakes the app for a new number on the screen, at most a few times a second.
struct Pace(Instant);

impl Pace {
    fn tick(&mut self, wake: &impl Fn()) {
        if self.0.elapsed() > Duration::from_millis(400) {
            self.0 = Instant::now();
            wake();
        }
    }
}

// ------------------------------------------------------------------ recordings

fn video(v: &tw::Video, q: &Quality, from: f64, to: Option<f64>, dir: &Path, st: &State, wake: &impl Fn()) -> Result<PathBuf, String> {
    st.begin();
    wake();
    let all = hls::pieces(&v.id, &q.name)?;
    let pieces = between(all, from, to);
    if pieces.is_empty() {
        return Err("There's nothing between those times.".into());
    }
    let secs: f64 = pieces.iter().map(|p| p.secs).sum();
    std::fs::create_dir_all(dir).map_err(|e| format!("Can't use {}: {e}", dir.display()))?;
    room(dir, q.kbps as u64 * 125 * secs as u64)?;

    let audio = q.height == 0;
    let fragmented = pieces[0].map.is_some();
    let ffmpeg = tools::ffmpeg();
    let ext = match (ffmpeg, audio) {
        (Some(_), true) => "m4a",
        (Some(_), false) => "mp4",
        (None, _) if fragmented => "mp4",
        (None, _) => "ts",
    };
    let range = (from > 0.0 || to.is_some()).then(|| format!(" {}-{}", stamp(from), to.map_or("end".into(), stamp))).unwrap_or_default();
    let path = free_name(dir, &file_stem(&v.user.name, &v.title, &format!("{}{range}", v.id)), ext);
    let part = part_of(&path);
    let mut out = match ffmpeg {
        Some(exe) => Out::ffmpeg(exe, &part, fragmented, audio, v)?,
        None => Out::File(std::fs::File::create(&part).map_err(|e| e.to_string())?),
    };
    let wrote = join(&pieces, &mut out, st, wake);
    // (its own message says more than "the pipe was closed")
    let ended = out.finish(wrote.is_err());
    let r = match (wrote, ended) {
        (Err(e), Err(ff)) if e.starts_with(WRITE) && !ff.is_empty() => Err(ff),
        (Err(e), _) | (Ok(()), Err(e)) => Err(e),
        _ => std::fs::rename(&part, &path).map_err(|e| e.to_string()),
    };
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map(|_| path)
}

/// The pieces that play between two times. Pieces are whole (usually 10 s), so it can begin
/// and end a few seconds outside them.
fn between(all: Vec<hls::Piece>, from: f64, to: Option<f64>) -> Vec<hls::Piece> {
    let mut t = 0.0;
    all.into_iter()
        .filter(|p| {
            let at = t;
            t += p.secs;
            t > from + 0.05 && to.is_none_or(|to| at < to - 0.05)
        })
        .collect()
}

const WRITE: &str = "Can't write the file";

/// Fetches the pieces, a few at a time, and writes them in order.
fn join(pieces: &[hls::Piece], out: &mut Out, st: &State, wake: &impl Fn()) -> Result<(), String> {
    struct Shared {
        next: usize,
        written: usize,
        stop: bool,
        got: BTreeMap<usize, Result<Vec<u8>, String>>,
    }
    let sh = Mutex::new(Shared { next: 0, written: 0, stop: false, got: BTreeMap::new() });
    let cv = Condvar::new();
    std::thread::scope(|s| {
        for _ in 0..AT_ONCE.min(pieces.len()) {
            s.spawn(|| {
                loop {
                    let i = {
                        let mut g = sh.lock().unwrap();
                        while !g.stop && g.next < pieces.len() && g.next >= g.written + AHEAD {
                            g = cv.wait(g).unwrap();
                        }
                        if g.stop || g.next >= pieces.len() {
                            return;
                        }
                        g.next += 1;
                        g.next - 1
                    };
                    let r = fetch(&pieces[i].url, &|| st.cancelled() || sh.lock().unwrap().stop);
                    sh.lock().unwrap().got.insert(i, r);
                    cv.notify_all();
                }
            });
        }
        let mut pace = Pace(Instant::now());
        let mut run = || -> Result<(), String> {
            let mut map: Option<&str> = None;
            for (i, p) in pieces.iter().enumerate() {
                let data = {
                    let mut g = sh.lock().unwrap();
                    loop {
                        if st.cancelled() {
                            return Err(CANCELLED.into());
                        }
                        if let Some(r) = g.got.remove(&i) {
                            break r?;
                        }
                        g = cv.wait_timeout(g, Duration::from_millis(300)).unwrap().0;
                    }
                };
                // fragmented MP4: its header goes before the pieces it's for
                if p.map.as_deref() != map {
                    map = p.map.as_deref();
                    if let Some(u) = map {
                        let head = fetch(u, &|| st.cancelled())?;
                        out.write(&head)?;
                    }
                }
                out.write(&data)?;
                st.bytes.fetch_add(data.len() as u64, Relaxed);
                st.part.store((i as u64 + 1) * 10000 / pieces.len() as u64, Relaxed);
                sh.lock().unwrap().written = i + 1;
                cv.notify_all();
                pace.tick(wake);
            }
            Ok(())
        };
        let r = run();
        sh.lock().unwrap().stop = true;
        cv.notify_all();
        r
    })
}

/// Reads to the end, unless it's to stop meanwhile.
fn read(mut from: impl Read, stop: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    let (mut out, mut buf) = (vec![], vec![0u8; 64 << 10]);
    loop {
        if stop() {
            return Err(CANCELLED.into());
        }
        match from.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// One piece, asked for again when the connection fails.
fn fetch(url: &str, stop: &dyn Fn() -> bool) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for wait in [0u64, 1, 2, 4, 8, 15, 30] {
        for _ in 0..wait * 5 {
            if stop() {
                return Err(CANCELLED.into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if stop() {
            return Err(CANCELLED.into());
        }
        let r = tw::agent()
            .get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .call()
            .map_err(|e| e.to_string())
            .and_then(|mut r| match r.status().as_u16() {
                200 => read(r.body_mut().with_config().limit(200 << 20).reader(), stop),
                n => Err(format!("HTTP {n}")),
            });
        match r {
            Ok(b) => return Ok(b),
            Err(e) => last = e,
        }
    }
    Err(format!("The download kept failing ({last})."))
}

/// Where the pieces go.
enum Out {
    File(std::fs::File),
    Ffmpeg(Child, std::thread::JoinHandle<String>),
}

impl Out {
    fn ffmpeg(exe: &Path, to: &Path, fragmented: bool, audio: bool, v: &tw::Video) -> Result<Out, String> {
        let mut c = Command::new(exe);
        c.args(["-hide_banner", "-loglevel", "error", "-f", if fragmented { "mp4" } else { "mpegts" }, "-i", "pipe:0"]);
        if !audio {
            c.args(["-map", "0:v:0"]);
        }
        c.args(["-map", "0:a:0?", "-c", "copy"]);
        c.arg("-metadata").arg(format!("title={}", v.title)).arg("-metadata").arg(format!("artist={}", v.user.name));
        c.args(["-f", "mp4", "-y"]).arg(to);
        c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).creation_flags(tools::NO_WINDOW);
        let mut child = c.spawn().map_err(|e| format!("ffmpeg: {e}"))?;
        let err = child.stderr.take();
        // its last message (read all along, so it never waits for us)
        let said = std::thread::spawn(move || {
            use std::io::BufRead;
            let lines = err.into_iter().flat_map(|e| std::io::BufReader::new(e).split(b'\n').map_while(Result::ok));
            lines.fold(String::new(), |last, l| {
                let l = String::from_utf8_lossy(&l).trim().to_string();
                if l.is_empty() { last } else { l }
            })
        });
        Ok(Out::Ffmpeg(child, said))
    }

    fn write(&mut self, b: &[u8]) -> Result<(), String> {
        match self {
            Out::File(f) => f.write_all(b),
            Out::Ffmpeg(c, _) => c.stdin.as_mut().ok_or(std::io::ErrorKind::BrokenPipe.into()).and_then(|i| i.write_all(b)),
        }
        .map_err(|e| format!("{WRITE}: {e}"))
    }

    fn finish(self, kill: bool) -> Result<(), String> {
        match self {
            Out::File(f) => f.sync_all().map_err(|e| format!("{WRITE}: {e}")),
            Out::Ffmpeg(mut c, said) => {
                drop(c.stdin.take());
                if kill {
                    // it may have ended by itself already, saying why
                    std::thread::sleep(Duration::from_millis(50));
                    let _ = c.kill();
                }
                let ok = c.wait().is_ok_and(|s| s.success());
                let said = said.join().unwrap_or_default();
                if ok { Ok(()) } else { Err(if said.is_empty() { "ffmpeg couldn't write the file.".into() } else { said }) }
            }
        }
    }
}

// ------------------------------------------------------------------ clips

fn clip(c: &tw::Clip, q: &Quality, dir: &Path, st: &State, wake: &impl Fn()) -> Result<PathBuf, String> {
    st.begin();
    let files = tw::clip_files(&c.slug)?;
    let f = files.iter().find(|f| clip_name(f.0, f.1) == q.name).or(files.first()).ok_or("This clip has no video.")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("Can't use {}: {e}", dir.display()))?;
    let path = free_name(dir, &file_stem(&c.user.name, &c.title, &c.slug), "mp4");
    let part = part_of(&path);
    let save = || -> Result<(), String> {
        let mut r = tw::agent().get(&f.2).config().timeout_global(Some(Duration::from_secs(600))).build().call().map_err(|e| e.to_string())?;
        if r.status() != 200 {
            return Err(format!("Twitch didn't send the clip (HTTP {}).", r.status().as_u16()));
        }
        let size = r.headers().get("content-length").and_then(|l| l.to_str().ok()).and_then(|l| l.parse::<u64>().ok()).unwrap_or(0);
        room(dir, size)?;
        let mut out = std::fs::File::create(&part).map_err(|e| format!("{WRITE}: {e}"))?;
        let mut from = r.body_mut().with_config().limit(4 << 30).reader();
        let (mut buf, mut done, mut pace) = (vec![0u8; 128 << 10], 0u64, Pace(Instant::now()));
        loop {
            if st.cancelled() {
                return Err(CANCELLED.into());
            }
            let n = from.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| format!("{WRITE}: {e}"))?;
            done += n as u64;
            st.bytes.store(done, Relaxed);
            if size > 0 {
                st.part.store((done * 10000 / size).min(10000), Relaxed);
            }
            pace.tick(wake);
        }
        if size > 0 && done < size {
            return Err("The connection broke. Try again.".into());
        }
        Ok(())
    };
    let r = save().and_then(|_| std::fs::rename(&part, &path).map_err(|e| e.to_string()));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r.map(|_| path)
}

// ------------------------------------------------------------------ files

/// "Channel - Title [id]", without what Windows doesn't allow in names.
fn file_stem(user: &str, title: &str, id: &str) -> String {
    let clean = |s: &str, max: usize| {
        let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
        let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        s.chars().take(max).collect::<String>().trim().to_string()
    };
    format!("{} - {} [{}]", clean(user, 40), clean(title, 90), clean(id, 80))
}

fn part_of(p: &Path) -> PathBuf {
    let mut n = p.as_os_str().to_owned();
    n.push(".part");
    n.into()
}

/// A name that isn't taken: never writes over a file.
fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    std::iter::once(first).chain((2..).map(|n| dir.join(format!("{stem} ({n}).{ext}")))).find(|p| !p.exists() && !part_of(p).exists()).unwrap()
}

/// Stops early when it clearly won't fit.
fn room(dir: &Path, need: u64) -> Result<(), String> {
    match tools::free_space(dir) {
        Some(free) if need > free => Err(format!("Not enough room: it needs about {}, and {} is free.", size(need), size(free))),
        _ => Ok(()),
    }
}

pub fn size(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.0} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{} KB", b.div_ceil(1024)),
    }
}

/// 3723 as "1h02m03s" (file names can't have colons)
fn stamp(t: f64) -> String {
    let t = t as u64;
    format!("{}h{:02}m{:02}s", t / 3600, t / 60 % 60, t % 60)
}

/// "1:02:03", "62:03" or "90" as seconds.
pub fn parse_clock(t: &str) -> Option<f64> {
    let parts: Vec<&str> = t.trim().split(':').collect();
    if parts.len() > 3 {
        return None;
    }
    parts.iter().try_fold(0.0, |sum, p| {
        let p = p.trim();
        (!p.is_empty() && p.len() < 6 && p.bytes().all(|b| b.is_ascii_digit())).then(|| sum * 60.0 + p.parse::<f64>().unwrap_or(0.0))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_clock("1:02:03"), Some(3723.0));
        assert_eq!(parse_clock(" 62:03 "), Some(3723.0));
        assert_eq!(parse_clock("90"), Some(90.0));
        for bad in ["", "1:", ":5", "a", "1:2:3:4", "-5", "1.5"] {
            assert_eq!(parse_clock(bad), None, "{bad}");
        }
        assert_eq!(stamp(3723.0), "1h02m03s");
    }

    #[test]
    fn the_pieces_around_two_times() {
        let all = || (0..6).map(|i| hls::Piece { url: i.to_string(), secs: 10.0, map: None }).collect::<Vec<_>>();
        let urls = |f, t| between(all(), f, t).into_iter().map(|p| p.url).collect::<String>();
        assert_eq!(urls(0.0, None), "012345");
        assert_eq!(urls(15.0, Some(31.0)), "123");
        assert_eq!(urls(20.0, Some(30.0)), "2");
        assert_eq!(urls(90.0, None), "");
    }

    #[test]
    fn names_windows_accepts() {
        assert_eq!(file_stem("A/b", "What?  <now>: \"x\" | y*", "1"), "A b - What now x y [1]");
        assert!(file_stem("u", &"é".repeat(300), "1").chars().count() < 110);
    }

    /// `TW_VODS=<id> TW_TO=<folder> [TW_CLIPS_OF=<channel>] cargo test save_for_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn save_for_real() {
        let dir = PathBuf::from(std::env::var("TW_TO").unwrap());
        let id = std::env::var("TW_VODS").unwrap();
        let item = Item::Video(tw::video_info(&id).unwrap());
        let qs = qualities(&item).unwrap();
        println!("{qs:?}");
        let run = |item: &Item, q: &Quality, from, to, cancel: bool| {
            let t = Instant::now();
            let j = start(item.clone(), q.clone(), from, to, dir.clone(), || {});
            while j.state.running() {
                if cancel && j.state.progress() > 0.1 {
                    j.state.cancel();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let r = j.state.outcome.lock().unwrap().clone().unwrap();
            println!("{} {:?} {} in {:?}", q.name, r, size(j.state.bytes.load(Relaxed)), t.elapsed());
            r
        };
        run(&item, &qs[0], 600.0, Some(720.0), false).unwrap();
        run(&item, qs.iter().find(|q| q.height == 0).unwrap(), 600.0, Some(1200.0), false).unwrap();
        assert_eq!(run(&item, &qs[0], 600.0, Some(1200.0), true), Err(CANCELLED.into()));
        if let Ok(login) = std::env::var("TW_CLIPS_OF") {
            let c = Item::Clip(tw::clips(&login, tw::Period::Week).unwrap().remove(0));
            let qs = qualities(&c).unwrap();
            run(&c, &qs[0], 0.0, None, false).unwrap();
        }
    }
}
