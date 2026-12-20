//! The video player: mpv running as a child window inside ours (`--wid`), controlled over
//! its JSON IPC pipe. mpv decodes on the GPU. What it plays comes from `hls` (live streams and
//! recordings, ads left out) or straight from Twitch (clips).

use crate::hls;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{BLACK_BRUSH, GetStockObject};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// What to play.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// a channel's live stream, by login
    Live(String),
    /// a recording, by id
    Vod(String),
    /// a clip, by slug
    Clip(String),
    /// a downloaded file, by path
    File(String),
}

impl Source {
    /// A file with only sound in it.
    pub fn only_sound(&self) -> bool {
        matches!(self, Source::File(p) if p.to_lowercase().ends_with(".m4a"))
    }
}

#[derive(Debug, Default)]
pub struct State {
    pub source: Option<Source>,
    pub time: f64,
    pub duration: f64,
    pub paused: bool,
    pub speed: f64,
    pub volume: f64,
    pub muted: bool,
    pub eof: bool,
    /// between `load` and the first frame
    pub loading: bool,
    pub buffering: bool,
    /// since when it's been buffering or loading
    pub stalled: Option<Instant>,
    pub cache_end: f64,
    pub error: Option<String>,
    pub last_log_error: String,
    pub size: (i64, i64),
    /// the qualities there are: (name, height), and the one playing
    pub qualities: Vec<(String, u32)>,
    pub playing: String,
    pub load_seq: u64,
    pub load_started: Option<Instant>,
    /// mpv started opening the file of the current `load` (earlier events are the old file's)
    pub file_started: bool,
    /// how long the last video took from `load` to its first frame
    pub startup: Option<Duration>,
    /// a seek mpv is still doing (since when): one at a time, or quick seeks pile up in mpv
    /// and finish out of order
    seeking: Option<Instant>,
    /// where to seek once the current seek is done (the latest asked for meanwhile)
    seek_next: Option<f64>,
    /// where the seek in progress goes
    seek_sent: f64,
    /// when the clock last moved, once the file is open (see `stands_still`)
    moved: Option<Instant>,
    /// how many times this video was nudged because it stood still
    nudges: u32,
}

/// How long an opened video may stand still before it's nudged, and how many times.
const STILL: Duration = Duration::from_millis(2500);
const NUDGES: u32 = 3;

impl State {
    /// A recording, clip or file that should be playing (it's open, not paused, and the next
    /// seconds are there) but whose clock doesn't move. Seeking gets it going.
    fn stands_still(&self) -> bool {
        let file = matches!(self.source, Some(Source::Vod(_) | Source::Clip(_) | Source::File(_)));
        let should = !self.paused && !self.buffering && !self.eof && self.error.is_none() && self.seeking.is_none();
        file && should && self.nudges < NUDGES && self.cache_end > self.time + 1.0 && self.moved.is_some_and(|m| m.elapsed() >= STILL)
    }
}

/// How long a seek may take before we stop waiting for mpv to say it's done.
const SEEK_WAIT: Duration = Duration::from_secs(4);

pub struct Player {
    child: Option<Child>,
    host: HWND,
    cmd: Sender<Value>,
    pub state: Arc<Mutex<State>>,
    placed: Option<([i32; 4], Vec<[i32; 4]>)>,
    /// the window has a shape (holes cut out of it)
    cut: bool,
    pub started: bool,
    wake: Option<Wake>,
    /// (video load the memory was last trimmed for, when)
    trimmed: (u64, Option<Instant>),
    /// the over-the-video animation playing (a newer one cancels it)
    bezel_gen: Arc<std::sync::atomic::AtomicU64>,
    /// seconds seeked by quick repeats, and when last: "20 seconds" after two presses
    seek_sum: std::cell::Cell<(f64, Option<Instant>)>,
    /// the pictures shown over the video (full screen's bars): per overlay, what's shown
    /// (a hash of place + pixels) and how many times its file was written
    overlays: [(Option<u64>, u32); 3],
    /// full screen on a screen of another shape: the screen's aspect ratio the video is
    /// padded out to, with its blurred colors in the bars (see `fill`)
    filled: Option<f64>,
}

unsafe impl Send for Player {}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn host_window(parent: isize) -> HWND {
    unsafe {
        let class = wide("TwitchRsVideoHost");
        let hinst = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(DefWindowProcW);
        wc.hInstance = hinst;
        wc.lpszClassName = class.as_ptr();
        wc.hbrBackground = GetStockObject(BLACK_BRUSH) as _;
        RegisterClassW(&wc);
        // WS_DISABLED: mouse and keyboard input go to our main window, not to mpv, so all
        // shortcuts (and the mouse wheel for volume) are handled in one place.
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            WS_CHILD | WS_DISABLED | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            0,
            0,
            16,
            9,
            parent as HWND,
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        )
    }
}

/// Puts mpv in a job object that closes with our process, so mpv never outlives the app
/// (even if the app crashes or is killed).
fn kill_with_us(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::JobObjects::*;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, std::mem::size_of_val(&info) as u32);
        AssignProcessToJobObject(job, child.as_raw_handle() as _);
        // the job handle stays open until the process exits
    }
}

fn open_pipe(name: &str) -> Option<std::fs::File> {
    // up to 15 s: mpv is ~125 MB, and its first start after an update or reboot can wait
    // that long on the disk and the virus scanner
    for _ in 0..375 {
        if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(name) {
            return Some(f);
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    None
}

#[derive(Clone, Debug)]
pub struct Options {
    pub volume: f64,
    pub hwdec: bool,
    pub quality: u32,
    pub low_latency: bool,
    pub block_ads: bool,
    pub compressor: bool,
    pub speed: f64,
    pub screenshot_dir: std::path::PathBuf,
}

/// Evens out loud and quiet (FrankerFaceZ's audio compressor).
const COMPRESSOR: &str = "lavfi=[acompressor=threshold=0.0158:ratio=6:knee=8:attack=5:release=250:makeup=3]";

impl Player {
    /// Creates the (hidden) video window. mpv itself starts on the first `load`.
    pub fn new(parent: isize) -> Player {
        let (tx, _rx) = channel();
        Player {
            child: None,
            host: host_window(parent),
            cmd: tx,
            state: Arc::new(Mutex::new(State { speed: 1.0, volume: 70.0, ..Default::default() })),
            placed: None,
            cut: false,
            started: false,
            wake: None,
            trimmed: (0, None),
            bezel_gen: Default::default(),
            seek_sum: std::cell::Cell::new((0.0, None)),
            overlays: [(None, 0); 3],
            filled: None,
        }
    }

    /// Plays one of the little animations over the video (see `bezel`).
    pub fn bezel(&self, b: crate::bezel::Bezel) {
        if !self.started {
            return;
        }
        let mut rc = unsafe { std::mem::zeroed() };
        if unsafe { GetClientRect(self.host, &mut rc) } == 0 || unsafe { IsWindowVisible(self.host) } == 0 {
            return;
        }
        crate::bezel::show(&self.cmd, &self.bezel_gen, (rc.right - rc.left, rc.bottom - rc.top), b);
    }

    pub fn toggle_mute(&self) {
        self.command(json!(["cycle", "mute"]));
        let (v, muted) = self.snapshot(|s| (s.volume, s.muted));
        self.bezel(crate::bezel::Bezel::Volume(v, !muted));
    }

    fn start(&mut self, opts: &Options, wake: Wake) -> Result<(), String> {
        self.wake = Some(wake.clone());
        self.filled = None;
        let mpv = crate::tools::mpv().ok_or("mpv isn't installed (winget install shinchiro.mpv).")?;
        let pipe = format!(r"\\.\pipe\twitch-rs-{}", std::process::id());
        let mut cmd = Command::new(mpv);
        cmd.arg(format!("--wid={}", self.host as isize))
            .arg(format!("--input-ipc-server={pipe}"))
            .args([
                "--config=no",
                "--terminal=no",
                "--idle=yes",
                "--force-window=yes",
                "--keep-open=yes",
                "--osc=no",
                "--input-default-bindings=no",
                "--input-vo-keyboard=no",
                "--input-cursor=no",
                "--cursor-autohide=no",
                "--osd-bar=no",
                "--osd-on-seek=no",
                "--osd-align-x=left",
                "--osd-align-y=top",
                "--osd-margin-x=14",
                "--osd-margin-y=12",
                "--osd-font=Segoe UI Semibold",
                "--osd-font-size=26",
                "--osd-border-size=1.5",
                "--osd-duration=1400",
                "--background-color=#000000",
                "--cache=yes",
                // ~30 s of a 1080p60 stream; more is just memory
                "--demuxer-max-bytes=32MiB",
                "--demuxer-max-back-bytes=8MiB",
                // no scripts: they'd each hold memory
                "--ytdl=no",
                "--load-stats-overlay=no",
                "--load-console=no",
                "--load-auto-profiles=no",
                "--load-select=no",
                "--load-commands=no",
                "--load-positioning=no",
                "--load-context-menu=no",
                // start as soon as a little is buffered
                "--cache-secs=30",
                "--demuxer-readahead-secs=20",
                "--network-timeout=12",
                "--hr-seek=yes",
                "--screenshot-format=png",
                "--sid=no",
                "--audio-display=no",
                // the app shows its own (media.rs): mpv's say "mpv.exe" and the stream's URL
                "--media-controls=no",
            ])
            // tracing on a PC without a sound device (the test VM): keep audio going on a
            // silent output
            .args(std::env::var_os("TW_TRACE").map(|_| "--ao=wasapi,null"))
            .arg(format!("--hwdec={}", if opts.hwdec { "auto-safe" } else { "no" }))
            .arg(format!("--volume={}", opts.volume))
            .arg(format!("--screenshot-directory={}", opts.screenshot_dir.display()));
        if opts.compressor {
            cmd.arg(format!("--af={COMPRESSOR}"));
        }
        cmd.arg(format!("--user-agent={}", crate::tw::UA));
        // testing only: extra mpv options, space separated
        if let Ok(extra) = std::env::var("TW_MPV_ARGS") {
            cmd.args(extra.split_whitespace());
        }
        if std::env::var_os("TW_TRACE").is_some() {
            cmd.arg(format!("--log-file={}", crate::store::cache_dir().join("mpv.log").display()));
        }
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(crate::tools::NO_WINDOW);
        let child = cmd.spawn().map_err(|e| format!("Couldn't start mpv: {e}"))?;
        kill_with_us(&child);
        self.child = Some(child);

        // connecting waits for mpv to be up (~0.2 s): in the background, so the stream lookup
        // runs meanwhile; commands wait in the channel until then
        let (tx, rx) = channel::<Value>();
        self.cmd = tx.clone();
        let state = self.state.clone();
        std::thread::spawn(move || {
            let (Some(events), Some(control)) = (open_pipe(&pipe), open_pipe(&pipe)) else {
                state.lock().unwrap().error = Some("mpv didn't start.".into());
                wake();
                return;
            };
            std::thread::spawn(move || writer(control, rx));
            // (gone once mpv is)
            let alive = Arc::new(());
            let (gone, st2, tx2) = (Arc::downgrade(&alive), state.clone(), tx.clone());
            std::thread::spawn(move || {
                // gives up on seeks mpv never reports done (and makes the one asked for since)
                while gone.strong_count() > 0 {
                    let mut st = st2.lock().unwrap();
                    if st.seeking.is_some_and(|at| at.elapsed() >= SEEK_WAIT) {
                        st.seeking = None;
                        if let Some(t) = st.seek_next.take() {
                            st.seeking = Some(Instant::now());
                            st.seek_sent = t;
                            if tx2.send(json!(["seek", t, "absolute+exact"])).is_err() {
                                return;
                            }
                        }
                    }
                    if st.stands_still() {
                        st.nudges += 1;
                        st.moved = Some(Instant::now());
                        note_still(&st);
                        // (the sound device can be what it's waiting for)
                        if st.nudges > 1 {
                            let _ = tx2.send(json!(["ao-reload"]));
                        }
                        st.seeking = Some(Instant::now());
                        st.seek_sent = st.time;
                        if tx2.send(json!(["seek", st.time, "absolute+exact"])).is_err() {
                            return;
                        }
                    }
                    drop(st);
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
            reader(events, state, tx, wake);
            drop(alive);
        });
        self.started = true;
        self.overlays = [(None, 0); 3];
        Ok(())
    }

    /// Shows pictures over the video (premultiplied BGRA, placed in pixels of the video
    /// window): mpv draws them, so they can be see-through, which our window can't be over
    /// mpv's. Ones no longer given are taken away.
    pub fn set_overlays(&mut self, parts: Vec<([i32; 4], Vec<u8>)>) {
        if !self.started {
            return;
        }
        for (i, slot) in self.overlays.iter_mut().enumerate() {
            let id = i + 1;
            let Some(([x, y, w, h], px)) = parts.get(i) else {
                if slot.0.take().is_some() {
                    let _ = self.cmd.send(json!(["overlay-remove", id]));
                }
                continue;
            };
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (x, y, w, h, px).hash(&mut hasher);
            let hash = hasher.finish();
            if slot.0 == Some(hash) {
                continue;
            }
            // mpv reads the file when it gets to the command: several files in turn, so one
            // isn't rewritten while mpv may still be reading it
            slot.1 = slot.1.wrapping_add(1);
            let path = crate::store::cache_dir().join(format!("overlay-{id}-{}.bgra", slot.1 % 8));
            if std::fs::write(&path, px).is_err() {
                continue;
            }
            slot.0 = Some(hash);
            let _ = self.cmd.send(json!(["overlay-add", id, x, y, path.to_string_lossy(), 0, "bgra", w, h, w * 4]));
        }
    }

    pub fn command(&self, args: Value) {
        let _ = self.cmd.send(args);
    }

    pub fn set(&self, prop: &str, v: Value) {
        self.command(json!(["set_property", prop, v]));
    }

    /// Fills the black bars around the video with its own colors, blurred and dimmed (full
    /// screen, when the screen's shape isn't the video's): `aspect` is the screen's, or None
    /// for plain black bars. A shader pads the picture out to that shape, so mpv fills the
    /// whole window with it.
    pub fn fill(&mut self, aspect: Option<f64>) {
        let aspect = aspect.map(|a| (a * 10000.0).round() / 10000.0);
        if aspect == self.filled || !self.started {
            return;
        }
        self.filled = aspect;
        match aspect {
            Some(a) => {
                let path = crate::store::cache_dir().join(format!("fill-{a:.4}.glsl"));
                if std::fs::write(&path, fill_shader(a)).is_err() {
                    return;
                }
                self.command(json!(["change-list", "glsl-shaders", "set", path.to_string_lossy()]));
                self.set("video-aspect-override", json!(a));
            }
            None => {
                self.command(json!(["change-list", "glsl-shaders", "clr", ""]));
                self.set("video-aspect-override", json!(-1));
            }
        }
    }

    pub fn osd(&self, text: &str) {
        self.command(json!(["show-text", text, 1400]));
    }

    /// Starts playing something, recordings from `start` seconds.
    pub fn load(&mut self, source: Source, start: f64, opts: &Options, wake: Wake) -> Result<(), String> {
        if !self.started {
            self.start(opts, wake.clone())?;
        }
        let seq = {
            let mut st = self.state.lock().unwrap();
            let same = st.source.as_ref() == Some(&source);
            let keep = (st.volume, st.muted, st.load_seq + 1, st.startup);
            let (qualities, playing) = if same { (std::mem::take(&mut st.qualities), std::mem::take(&mut st.playing)) } else { Default::default() };
            *st = State {
                source: Some(source.clone()),
                loading: true,
                time: start,
                speed: opts.speed,
                qualities,
                playing,
                // (mpv only tells when it changes)
                paused: st.paused,
                stalled: Some(Instant::now()),
                load_started: Some(Instant::now()),
                ..Default::default()
            };
            (st.volume, st.muted, st.load_seq, st.startup) = keep;
            st.load_seq
        };
        // stop the previous video right away instead of letting it play on while we look up
        self.set("pause", json!(true));
        self.set("speed", json!(opts.speed));
        open(self.state.clone(), self.cmd.clone(), wake, seq, source, start, opts.clone());
        Ok(())
    }

    pub fn compressor(&self, on: bool) {
        self.set("af", json!(if on { COMPRESSOR } else { "" }));
    }

    pub fn stop(&mut self) {
        if self.started {
            self.command(json!(["stop"]));
        }
        let mut st = self.state.lock().unwrap();
        st.source = None;
        st.loading = false;
        drop(st);
        hls::close();
        self.place(None, vec![]);
    }

    /// Quits mpv (when no video is open, so it holds no memory); the next `load` starts it again.
    pub fn shut_down(&mut self) {
        if self.started {
            self.command(json!(["quit"]));
            self.started = false;
            let (tx, _rx) = channel();
            self.cmd = tx;
        }
        if let Some(mut c) = self.child.take() {
            let wake = self.wake.clone();
            std::thread::spawn(move || {
                // give it a moment to quit cleanly
                let mut quit = false;
                for _ in 0..20 {
                    if matches!(c.try_wait(), Ok(Some(_))) {
                        quit = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if !quit {
                    let _ = c.kill();
                }
                // mpv can show the video window again while it quits: one more frame
                // lets `place` hide it for good
                if let Some(w) = wake {
                    w();
                }
            });
        }
    }

    /// mpv touches a lot of memory once while starting a video (the GPU driver, decoder setup)
    /// and then only needs a fraction of it: a few seconds after each video starts, and every
    /// few minutes, hand the untouched pages back to Windows (this app's too). Call per frame.
    pub fn trim_memory(&mut self) {
        let (seq, up) = self.snapshot(|s| (s.load_seq, s.load_started.zip(s.startup).map(|(l, d)| l + d)));
        let Some(up) = up else { return };
        let due = match self.trimmed {
            (s, _) if s != seq => up.elapsed() > Duration::from_secs(5),
            (_, Some(at)) => at.elapsed() > Duration::from_secs(300),
            _ => false,
        };
        if !due {
            return;
        }
        self.trimmed = (seq, Some(Instant::now()));
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        unsafe {
            if let Some(c) = &self.child {
                K32EmptyWorkingSet(c.as_raw_handle());
            }
            K32EmptyWorkingSet(GetCurrentProcess());
        }
    }

    pub fn toggle_pause(&self) {
        self.command(json!(["cycle", "pause"]));
        let (paused, eof) = self.snapshot(|s| (s.paused, s.eof));
        if !eof {
            self.bezel(if paused { crate::bezel::Bezel::Play } else { crate::bezel::Bezel::Pause });
        }
    }

    pub fn seek_to(&self, t: f64) {
        let mut st = self.state.lock().unwrap();
        st.time = t;
        st.eof = false;
        if st.seeking.is_some_and(|at| at.elapsed() < SEEK_WAIT) {
            // still busy with the last one: go there once it's done
            st.seek_next = Some(t);
            return;
        }
        st.seeking = Some(Instant::now());
        st.seek_next = None;
        st.seek_sent = t;
        drop(st);
        self.command(json!(["seek", t, "absolute+exact"]));
    }

    /// Shows how far a seek goes; quick ones the same way add up.
    pub fn seek_hint(&self, dt: f64) {
        // quick repeats the same way add up in the hint ("20 seconds")
        let (sum, at) = self.seek_sum.get();
        let sum = if at.is_some_and(|a| a.elapsed() < Duration::from_millis(900)) && sum.signum() == dt.signum() { sum + dt } else { dt };
        self.seek_sum.set((sum, Some(Instant::now())));
        self.bezel(crate::bezel::Bezel::Seek(sum));
    }

    pub fn seek_by(&self, dt: f64) {
        self.seek_hint(dt);
        let t = self.snapshot(|st| (st.time + dt).clamp(0.0, (st.duration - 0.5).max(0.0)));
        self.seek_to(t);
    }

    /// Positions the video window (physical pixels, relative to our client area), or hides it.
    /// `holes` (window-local rects x0,y0,x1,y1) are cut out of it, so our popups, menus and
    /// tooltips that overlap the video stay visible.
    pub fn place(&mut self, r: Option<[i32; 4]>, holes: Vec<[i32; 4]>) {
        let key = r.map(|r| (r, holes.clone()));
        if key == self.placed {
            // hidden, but something (mpv, while it quits) showed it again: a black box
            if key.is_none() && unsafe { IsWindowVisible(self.host) } != 0 {
                crate::backend::SHOW_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
                unsafe { ShowWindow(self.host, SW_HIDE) };
            }
            return;
        }
        // what was under it shows again
        crate::backend::SHOW_ALL.store(true, std::sync::atomic::Ordering::Relaxed);
        unsafe {
            use windows_sys::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, DeleteObject, RGN_DIFF, SetWindowRgn};
            match r {
                Some([x, y, w, h]) => {
                    let old_size = self.placed.as_ref().map(|(o, _)| (o[2], o[3]));
                    SetWindowPos(self.host, HWND_TOP, x, y, w.max(1), h.max(1), SWP_NOACTIVATE | SWP_SHOWWINDOW);
                    let old_holes = self.placed.as_ref().map(|(_, hh)| hh.clone()).unwrap_or_default();
                    if holes.is_empty() {
                        if std::mem::take(&mut self.cut) {
                            SetWindowRgn(self.host, std::ptr::null_mut(), 1);
                        }
                    } else if holes != old_holes || old_size != Some((w, h)) {
                        let rgn = CreateRectRgn(0, 0, w, h);
                        for [x0, y0, x1, y1] in &holes {
                            let hr = CreateRectRgn(*x0, *y0, *x1, *y1);
                            CombineRgn(rgn, rgn, hr, RGN_DIFF);
                            DeleteObject(hr);
                        }
                        // the window owns the region from here on
                        SetWindowRgn(self.host, rgn, 1);
                        self.cut = true;
                    }
                }
                None => {
                    ShowWindow(self.host, SW_HIDE);
                }
            }
        }
        self.placed = key;
    }

    /// The video window (moved into the pop-out player and back).
    pub fn host(&self) -> isize {
        self.host as isize
    }

    /// Forgets where the video window was placed, so the next `place` moves it.
    pub fn replace_next(&mut self) {
        self.placed = None;
    }

    pub fn snapshot<T>(&self, f: impl FnOnce(&State) -> T) -> T {
        f(&self.state.lock().unwrap())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        if self.started {
            let _ = self.cmd.send(json!(["quit"]));
            std::thread::sleep(Duration::from_millis(150));
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
        }
        // the full screen bars' pictures
        for id in 1..=3 {
            for n in 0..8 {
                let _ = std::fs::remove_file(crate::store::cache_dir().join(format!("overlay-{id}-{n}.bgra")));
            }
        }
    }
}

/// Looks up where the video is (in the background) and has mpv open it, unless something else
/// was opened meanwhile (`seq`).
fn open(state: Arc<Mutex<State>>, cmd: Sender<Value>, wake: Wake, seq: u64, source: Source, start: f64, o: Options) {
    std::thread::spawn(move || {
        let r = match &source {
            Source::Live(login) => hls::open_live(login, o.quality, o.low_latency, o.block_ads),
            Source::Vod(id) => hls::open_vod(id, o.quality),
            Source::File(path) if std::path::Path::new(path).is_file() => Ok(hls::Opened { url: path.clone(), variants: vec![], playing: String::new(), secs: 0.0 }),
            Source::File(_) => Err("The file isn't there anymore. It was moved or deleted.".into()),
            Source::Clip(slug) => crate::tw::clip_files(slug).map(|files| {
                let variants: Vec<hls::Variant> = files.into_iter().map(|(h, fps, url)| hls::Variant { name: if fps > 30 { format!("{h}p{fps}") } else { format!("{h}p") }, height: h, fps, kbps: 0, url }).collect();
                let v = hls::pick(&variants, o.quality).cloned().unwrap_or_else(|| variants[0].clone());
                hls::Opened { url: v.url, playing: v.name, variants, secs: 0.0 }
            }),
        };
        let mut st = state.lock().unwrap();
        if st.load_seq != seq {
            return; // something else was opened meanwhile
        }
        match r {
            Ok(v) => {
                let send = |c: Value| {
                    let _ = cmd.send(c);
                };
                st.qualities = v.variants.iter().map(|v| (v.name.clone(), v.height)).collect();
                st.playing = v.playing;
                st.duration = v.secs;
                let live = matches!(source, Source::Live(_));
                // the live playlist: start near its end, and never give up waiting for more
                let mut lavf = json!({ "protocol_whitelist": "file,http,https,tls,tcp,crypto,data", "allowed_extensions": "ALL", "extension_picky": "0" });
                if live {
                    lavf["live_start_index"] = json!(if o.low_latency { "-2" } else { "-4" });
                    lavf["max_reload"] = json!("100000");
                    lavf["m3u8_hold_counters"] = json!("100000");
                }
                // (an option a build of FFmpeg doesn't know is only a warning)
                send(json!(["set_property", "demuxer-lavf-o", lavf]));
                send(json!(["set_property", "start", if start > 1.0 && !live { format!("{start:.1}") } else { "none".into() }]));
                send(json!(["set_property", "pause", false]));
                send(json!(["loadfile", v.url, "replace"]));
                // again: at the end of the video before, mpv pauses itself right after being
                // told to play (`--keep-open`), and the new one would open paused
                send(json!(["set_property", "pause", false]));
            }
            Err(e) => {
                st.error = Some(e);
                st.loading = false;
                st.stalled = None;
            }
        }
        drop(st);
        wake();
    });
}

fn writer(pipe: std::fs::File, rx: Receiver<Value>) {
    let mut out = match pipe.try_clone() {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut input = BufReader::new(pipe);
    let mut id = 1u64;
    let mut send = |cmd: Value, input: &mut BufReader<std::fs::File>| -> bool {
        id += 1;
        let line = json!({ "command": cmd, "request_id": id }).to_string() + "\n";
        if out.write_all(line.as_bytes()).is_err() {
            return false;
        }
        // read until our reply (this connection has events disabled)
        let mut buf = String::new();
        loop {
            buf.clear();
            match input.read_line(&mut buf) {
                Ok(0) | Err(_) => return false,
                Ok(_) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&buf) {
                        if v.get("request_id").and_then(Value::as_u64) == Some(id) {
                            return true;
                        }
                    }
                }
            }
        }
    };
    if !send(json!(["disable_event", "all"]), &mut input) {
        return;
    }
    while let Ok(cmd) = rx.recv() {
        if !send(cmd, &mut input) {
            return;
        }
    }
}


const OBSERVE: [&str; 10] = [
    "time-pos",
    "duration",
    "pause",
    "speed",
    "volume",
    "mute",
    "eof-reached",
    "paused-for-cache",
    "demuxer-cache-time",
    "video-params",
];

fn reader(pipe: std::fs::File, state: Arc<Mutex<State>>, cmd: Sender<Value>, wake: Wake) {
    let Ok(mut out) = pipe.try_clone() else { return };
    for (i, p) in OBSERVE.iter().enumerate() {
        let _ = out.write_all((json!({ "command": ["observe_property", i + 1, p] }).to_string() + "\n").as_bytes());
    }
    let level = if std::env::var_os("TW_TRACE").is_some() { "warn" } else { "error" };
    let _ = out.write_all((json!({ "command": ["request_log_messages", level] }).to_string() + "\n").as_bytes());
    let input = BufReader::new(pipe);
    let mut last_tick = -1i64;
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let ev = v.get("event").and_then(Value::as_str).unwrap_or("");
        let mut repaint = true;
        let mut st = state.lock().unwrap();
        match ev {
            "property-change" => {
                let data = v.get("data").cloned().unwrap_or(Value::Null);
                let f = data.as_f64();
                let b = data.as_bool().unwrap_or(false);
                match v.get("name").and_then(Value::as_str).unwrap_or("") {
                    "time-pos" => {
                        if let Some(t) = f {
                            st.moved = st.moved.map(|_| Instant::now());
                            // mid-seek, mpv still reports where it was (or an older target):
                            // keep showing where we're going, so the seek bar doesn't jump back
                            // and a quick second seek adds to the right place
                            let busy = st.seeking.is_some_and(|at| at.elapsed() < SEEK_WAIT);
                            if !busy {
                                st.time = t;
                            }
                            if st.loading && st.file_started && t > 0.0 {
                                started(&mut st);
                            }
                            // the UI only needs a few frames a second for the clock and seek bar
                            let tick = (t * 2.0) as i64;
                            repaint = tick != last_tick;
                            last_tick = tick;
                        } else {
                            repaint = false;
                        }
                    }
                    "duration" => {
                        // (mpv doesn't know a live stream's; ours is from the playlist)
                        if let Some(d) = f.filter(|d| *d > 0.0) {
                            st.duration = d;
                        }
                    }
                    "pause" => {
                        st.paused = b;
                        st.moved = st.moved.map(|_| Instant::now());
                    }
                    "speed" => st.speed = f.unwrap_or(1.0),
                    "volume" => st.volume = f.unwrap_or(100.0),
                    "mute" => st.muted = b,
                    "eof-reached" => {
                        st.eof = b;
                    }
                    "paused-for-cache" => {
                        st.buffering = b;
                        st.moved = st.moved.map(|_| Instant::now());
                        st.stalled = b.then(Instant::now);
                    }
                    "demuxer-cache-time" => {
                        st.cache_end = f.unwrap_or(0.0);
                        repaint = false;
                    }
                    "video-params" => {
                        let g = |k: &str| data.get(k).and_then(Value::as_i64).unwrap_or(0);
                        st.size = (g("w"), g("h"));
                    }
                    _ => repaint = false,
                }
            }
            "file-loaded" => {
                st.seeking = None;
                st.seek_next = None;
                st.error = None;
                st.moved = Some(Instant::now());
            }
            "start-file" => st.file_started = true,
            "playback-restart" => {
                if let Some(t) = st.seek_next.take().filter(|t| (t - st.seek_sent).abs() > 0.05) {
                    st.seek_sent = t;
                    st.seeking = Some(Instant::now());
                    let _ = cmd.send(json!(["seek", t, "absolute+exact"]));
                } else {
                    st.seeking = None;
                }
                if st.loading && st.file_started {
                    started(&mut st);
                }
            }
            "end-file" => {
                if v.get("reason").and_then(Value::as_str) == Some("error") {
                    let detail = if st.last_log_error.is_empty() {
                        v.get("file_error").and_then(Value::as_str).unwrap_or("unknown error").to_string()
                    } else {
                        st.last_log_error.clone()
                    };
                    st.error = Some(detail);
                    st.loading = false;
                    st.stalled = None;
                }
            }
            "log-message" => {
                let text = v.get("text").and_then(Value::as_str).unwrap_or("").trim().to_string();
                let level = v.get("level").and_then(Value::as_str).unwrap_or("");
                seek_trace(&format!("mpv {level} {}: {text}", v.get("prefix").and_then(Value::as_str).unwrap_or("")));
                if level != "error" && level != "fatal" {
                    continue;
                }
                if !text.is_empty() {
                    st.last_log_error = text.trim_start_matches("ERROR: ").to_string();
                }
                repaint = false;
            }
            _ => repaint = false,
        }
        drop(st);
        if repaint {
            wake();
        }
    }
}

/// Keeps a note of a video that stood still (in the cache folder's stood-still.log).
fn note_still(st: &State) {
    let path = crate::store::cache_dir().join("stood-still.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 64 << 10) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let when = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "{when} {:?} {} at {:.2}, loaded up to {:.2}, still loading: {}, try {}", st.source, st.playing, st.time, st.cache_end, st.loading, st.nudges);
    }
}

/// With TW_TRACE, what mpv said (in the cache folder's mpv-events.log).
fn seek_trace(line: &str) {
    use std::sync::OnceLock;
    static START: OnceLock<Option<Instant>> = OnceLock::new();
    let Some(start) = START.get_or_init(|| std::env::var_os("TW_TRACE").map(|_| Instant::now())) else { return };
    let path = crate::store::cache_dir().join("mpv-events.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{:8.3} {line}", start.elapsed().as_secs_f64());
    }
}

/// The first frame is up: note how long it took.
fn started(st: &mut State) {
    st.loading = false;
    st.stalled = None;
    st.startup = st.load_started.map(|s| s.elapsed());
    seek_trace(&format!("{:?} started after {:?}", st.source, st.startup.unwrap_or_default()));
}

/// The shader behind [`Player::fill`]: shrinks the picture to a few dozen pixels, blurs
/// that, and pads the picture out to the screen's aspect ratio `a` with it (zoomed to cover,
/// dimmed toward the screen's edges). The picture itself keeps its pixels as they are.
fn fill_shader(a: f64) -> String {
    let wide = format!("MAIN.w MAIN.h {a} * >");
    let shader = r#"//!HOOK MAIN
//!BIND HOOKED
//!SAVE TWFILL_A
//!WIDTH 64
//!HEIGHT 64 MAIN.h * MAIN.w /
//!DESC twitch-rs fill: shrink
vec4 hook() {
    vec2 step = vec2(1.0 / 64.0) * vec2(1.0, HOOKED_size.x / HOOKED_size.y) / 6.0;
    vec4 c = vec4(0.0);
    for (int y = 0; y < 6; y++)
        for (int x = 0; x < 6; x++)
            c += HOOKED_tex(HOOKED_pos + (vec2(float(x), float(y)) - 2.5) * step);
    return c / 36.0;
}

//!HOOK MAIN
//!BIND TWFILL_A
//!SAVE TWFILL_B
//!WIDTH TWFILL_A.w
//!HEIGHT TWFILL_A.h
//!DESC twitch-rs fill: blur across
vec4 hook() {
    vec4 c = vec4(0.0);
    float t = 0.0;
    for (int i = -10; i <= 10; i++) {
        float w = exp(-float(i * i) / 40.0);
        c += w * TWFILL_A_tex(TWFILL_A_pos + vec2(float(i), 0.0) * TWFILL_A_pt);
        t += w;
    }
    return c / t;
}

//!HOOK MAIN
//!BIND TWFILL_B
//!SAVE TWFILL_C
//!WIDTH TWFILL_B.w
//!HEIGHT TWFILL_B.h
//!DESC twitch-rs fill: blur down
vec4 hook() {
    vec4 c = vec4(0.0);
    float t = 0.0;
    for (int i = -10; i <= 10; i++) {
        float w = exp(-float(i * i) / 40.0);
        c += w * TWFILL_B_tex(TWFILL_B_pos + vec2(0.0, float(i)) * TWFILL_B_pt);
        t += w;
    }
    return c / t;
}

//!HOOK MAIN
//!BIND HOOKED
//!BIND TWFILL_C
//!WIDTH MAIN.w @WIDE * MAIN.h @A * 1 @WIDE - * +
//!HEIGHT MAIN.w @A / @WIDE * MAIN.h 1 @WIDE - * +
//!DESC twitch-rs fill: pad
vec4 hook() {
    float v = HOOKED_size.x / HOOKED_size.y;
    float a = @A;
    // the picture's share of the padded frame, and the blurred copy's (zoomed to cover it)
    vec2 f = v > a ? vec2(1.0, a / v) : vec2(v / a, 1.0);
    vec2 cover = v > a ? vec2(a / v, 1.0) : vec2(1.0, v / a);
    vec2 q = (HOOKED_pos - 0.5) / f + 0.5;
    if (q.x >= 0.0 && q.x <= 1.0 && q.y >= 0.0 && q.y <= 1.0)
        return HOOKED_tex((floor(q * HOOKED_size) + 0.5) * HOOKED_pt);
    vec3 c = TWFILL_C_tex((HOOKED_pos - 0.5) * cover + 0.5).rgb;
    // brightest against the picture, darker toward the screen's edges
    vec2 out_ = max(abs(q - 0.5) - 0.5, 0.0) * f;
    float far = max(out_.x / max(0.5 - f.x * 0.5, 0.001), out_.y / max(0.5 - f.y * 0.5, 0.001));
    return vec4(c * mix(0.62, 0.3, clamp(far, 0.0, 1.0)), 1.0);
}
"#;
    shader.replace("@WIDE", &wide).replace("@A", &format!("{a}"))
}
