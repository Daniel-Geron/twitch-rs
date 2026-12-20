//! The pop-out player: the video in a window of its own that stays on top of everything and
//! can be dragged to any monitor and resized. mpv's window is moved into it (and back), so
//! playback never restarts. A thin bar at the bottom has the seek bar, play/pause, volume, the
//! title and time, "back to the app" and close; double-clicking the video also brings it back.

use std::sync::atomic::{AtomicI32, AtomicIsize, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DwmExtendFrameIntoClientArea, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::MARGINS;
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_RIGHT, VK_SPACE, VK_UP};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::player::Wake;

/// What happened in the pop-out window, for the app to act on.
pub enum Event {
    /// put the video back into the app
    Back,
    /// stop the video and close the window
    Close,
    TogglePause,
    /// to this part (0..1) of the video
    Seek(f32),
    SeekBy(f64),
    Mute,
    /// 0..1
    Volume(f32),
    VolumeBy(f64),
    /// the window was moved or resized (screen rect: x, y, w, h)
    Moved([i32; 4]),
}

/// What the bar shows; the app updates it every frame.
#[derive(Clone, Default, PartialEq)]
pub struct Info {
    pub title: String,
    pub paused: bool,
    pub status: String,
    /// how far along it is (0..1), and its length in seconds
    pub part: f32,
    pub duration: f64,
    pub can_seek: bool,
    pub volume: f32,
}

/// What the pointer is dragging.
#[derive(Clone, Copy, PartialEq)]
enum Grip {
    Seek,
    Volume,
}

static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());
static INFO: Mutex<Option<Info>> = Mutex::new(None);
static WAKE: OnceLock<Wake> = OnceLock::new();
/// the mpv host window inside the pop-out
static HOST: AtomicIsize = AtomicIsize::new(0);
/// what's being dragged, and to where (0..1)
static DRAG: Mutex<Option<(Grip, f32)>> = Mutex::new(None);
/// wheel movement too small for a step so far (touchpads)
static WHEEL: AtomicI32 = AtomicI32::new(0);

const BAR: i32 = 40;
const EDGE: i32 = 7;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn push(e: Event) {
    EVENTS.lock().unwrap().push(e);
    if let Some(w) = WAKE.get() {
        w();
    }
}

/// Events since the last call.
pub fn take_events() -> Vec<Event> {
    std::mem::take(&mut *EVENTS.lock().unwrap())
}

pub struct Popout {
    hwnd: HWND,
    main: HWND,
}

impl Popout {
    /// Opens the pop-out at `rect` (screen pixels; default: bottom right of the main monitor)
    /// and moves the video window `host` into it.
    pub fn open(host: isize, main: isize, rect: Option<[i32; 4]>, wake: Wake) -> Option<Popout> {
        let _ = WAKE.set(wake);
        unsafe {
            let class = wide("TwitchRsPopout");
            let hinst = GetModuleHandleW(std::ptr::null());
            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.style = CS_DBLCLKS;
            wc.lpfnWndProc = Some(proc_);
            wc.hInstance = hinst;
            wc.lpszClassName = class.as_ptr();
            wc.hCursor = LoadCursorW(std::ptr::null_mut(), IDC_ARROW);
            wc.hbrBackground = GetStockObject(BLACK_BRUSH) as _;
            RegisterClassW(&wc); // fails harmlessly when already registered
            let [x, y, w, h] = rect.filter(|r| on_screen(*r)).unwrap_or_else(default_rect);
            let title = wide("Twitch");
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.as_ptr(),
                title.as_ptr(),
                // a thick frame keeps Windows' shadow, rounded corners and snapping; it's
                // drawn over by the client area (WM_NCCALCSIZE)
                WS_POPUP | WS_THICKFRAME | WS_CLIPCHILDREN,
                x,
                y,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let m = MARGINS { cxLeftWidth: 0, cxRightWidth: 0, cyTopHeight: 0, cyBottomHeight: 1 };
            DwmExtendFrameIntoClientArea(hwnd, &m);
            let round: u32 = 2; // DWMWCP_ROUND
            DwmSetWindowAttribute(hwnd, 33, &round as *const u32 as _, 4);
            HOST.store(host, Ordering::Relaxed);
            SetWindowRgn(host as HWND, std::ptr::null_mut(), 0);
            SetParent(host as HWND, hwnd);
            layout(hwnd);
            ShowWindow(host as HWND, SW_SHOWNA);
            SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW);
            SetTimer(hwnd, 1, 250, None);
            Some(Popout { hwnd, main: main as HWND })
        }
    }

    /// Puts the video window back into the app's window (hidden until the app places it)
    /// and closes the pop-out.
    pub fn close(self) {
        unsafe {
            let host = HOST.swap(0, Ordering::Relaxed) as HWND;
            if !host.is_null() {
                ShowWindow(host, SW_HIDE);
                SetParent(host, self.main);
            }
            KillTimer(self.hwnd, 1);
            DestroyWindow(self.hwnd);
        }
        *INFO.lock().unwrap() = None;
        *DRAG.lock().unwrap() = None;
    }

    /// Updates the bar (repaints only when something changed).
    pub fn set_info(&self, info: Info) {
        let mut cur = INFO.lock().unwrap();
        if cur.as_ref() != Some(&info) {
            *cur = Some(info);
            unsafe {
                InvalidateRect(self.hwnd, std::ptr::null(), 0);
            }
        }
    }
}

fn scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

fn px(hwnd: HWND, v: i32) -> i32 {
    (v as f32 * scale(hwnd)).round() as i32
}

fn default_rect() -> [i32; 4] {
    unsafe {
        let mut wa: RECT = std::mem::zeroed();
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut wa as *mut RECT as _, 0);
        let (w, h) = (480, 270 + BAR);
        [wa.right - w - 24, wa.bottom - h - 24, w, h]
    }
}

/// True when a good part of the rect is on some monitor (monitors may have changed).
fn on_screen([x, y, w, h]: [i32; 4]) -> bool {
    unsafe {
        let r = RECT { left: x + w / 2 - 40, top: y, right: x + w / 2 + 40, bottom: y + 40.min(h) };
        !MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_null()
    }
}

fn client(hwnd: HWND) -> (i32, i32) {
    let mut r: RECT = unsafe { std::mem::zeroed() };
    unsafe { GetClientRect(hwnd, &mut r) };
    (r.right, r.bottom)
}

/// The video fills the window above the bar.
fn layout(hwnd: HWND) {
    let host = HOST.load(Ordering::Relaxed) as HWND;
    if host.is_null() {
        return;
    }
    let (w, h) = client(hwnd);
    unsafe {
        SetWindowPos(host, std::ptr::null_mut(), 0, 0, w, (h - px(hwnd, BAR)).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Button {
    Play,
    Mute,
    Back,
    Close,
}

/// Bar buttons: (button, left x, right x) in client pixels.
fn buttons(hwnd: HWND) -> [(Button, i32, i32); 4] {
    let (w, _) = client(hwnd);
    let b = px(hwnd, 40);
    [(Button::Play, 0, b), (Button::Mute, b, b + px(hwnd, 34)), (Button::Back, w - 2 * b, w - b), (Button::Close, w - b, w)]
}

fn button_at(hwnd: HWND, x: i32, y: i32) -> Option<Button> {
    let (_, h) = client(hwnd);
    if y < h - px(hwnd, BAR) {
        return None;
    }
    buttons(hwnd).iter().find(|(_, l, r)| x >= *l && x < *r).map(|b| b.0)
}

/// The track of the seek bar or the volume (left, right), when the window has room for it.
fn track(hwnd: HWND, g: Grip) -> Option<(i32, i32)> {
    let (w, _) = client(hwnd);
    match g {
        Grip::Seek => Some((px(hwnd, 10), w - px(hwnd, 10))),
        Grip::Volume => (w >= px(hwnd, 400)).then(|| (px(hwnd, 80), px(hwnd, 136))),
    }
}

fn grip_at(hwnd: HWND, x: i32, y: i32) -> Option<Grip> {
    let (_, h) = client(hwnd);
    let y = y - (h - px(hwnd, BAR));
    if y < 0 {
        return None;
    }
    let on = |g: Grip, pad: i32| track(hwnd, g).is_some_and(|(l, r)| x >= l - pad && x < r + pad);
    if y < px(hwnd, 10) {
        let can = INFO.lock().unwrap().as_ref().is_some_and(|i| i.can_seek);
        return (can && on(Grip::Seek, 0)).then_some(Grip::Seek);
    }
    on(Grip::Volume, px(hwnd, 4)).then_some(Grip::Volume)
}

/// Drags to the pointer: the volume follows at once, the video goes there on letting go.
fn drag_to(hwnd: HWND, g: Grip, x: i32) {
    let Some((l, r)) = track(hwnd, g) else { return };
    let f = ((x - l) as f32 / (r - l).max(1) as f32).clamp(0.0, 1.0);
    *DRAG.lock().unwrap() = Some((g, f));
    if g == Grip::Volume {
        push(Event::Volume(f));
    }
    repaint(hwnd);
}

fn repaint(hwnd: HWND) {
    let (w, h) = client(hwnd);
    let bar = RECT { left: 0, top: h - px(hwnd, BAR), right: w, bottom: h };
    unsafe { InvalidateRect(hwnd, &bar, 0) };
}

fn lparam_xy(l: LPARAM) -> (i32, i32) {
    ((l & 0xffff) as i16 as i32, ((l >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            // no visible frame: the client area is the whole window
            WM_NCCALCSIZE if wp != 0 => 0,
            WM_NCHITTEST => {
                let (sx, sy) = lparam_xy(lp);
                let mut pt = POINT { x: sx, y: sy };
                ScreenToClient(hwnd, &mut pt);
                let (w, h) = client(hwnd);
                let e = px(hwnd, EDGE);
                let (l, r, t, b) = (pt.x < e, pt.x >= w - e, pt.y < e, pt.y >= h - e);
                let hit = match (l, r, t, b) {
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT,
                    (_, true, ..) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (.., true) => HTBOTTOM,
                    // buttons and sliders are clicked; everything else drags the window
                    _ if button_at(hwnd, pt.x, pt.y).is_some() || grip_at(hwnd, pt.x, pt.y).is_some() => HTCLIENT,
                    _ => HTCAPTION,
                };
                hit as LRESULT
            }
            WM_NCLBUTTONDBLCLK if wp == HTCAPTION as WPARAM => {
                push(Event::Back);
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let (x, y) = lparam_xy(lp);
                if let Some(g) = grip_at(hwnd, x, y) {
                    SetCapture(hwnd);
                    drag_to(hwnd, g, x);
                }
                0
            }
            WM_MOUSEMOVE => {
                let held = *DRAG.lock().unwrap();
                if let Some((g, _)) = held {
                    drag_to(hwnd, g, lparam_xy(lp).0);
                }
                0
            }
            WM_CAPTURECHANGED => {
                let held = DRAG.lock().unwrap().take();
                if held.is_some() {
                    repaint(hwnd);
                }
                0
            }
            WM_MOUSEWHEEL => {
                let sum = WHEEL.load(Ordering::Relaxed) + ((wp >> 16) & 0xffff) as i16 as i32;
                let steps = sum / 120;
                WHEEL.store(sum - steps * 120, Ordering::Relaxed);
                if steps != 0 {
                    push(Event::VolumeBy(steps as f64 * 5.0));
                }
                0
            }
            WM_LBUTTONUP => {
                let (x, y) = lparam_xy(lp);
                let held = DRAG.lock().unwrap().take();
                if let Some((g, f)) = held {
                    ReleaseCapture();
                    // (shown there until the player says so itself)
                    if let Some(i) = INFO.lock().unwrap().as_mut() {
                        match g {
                            Grip::Seek => i.part = f,
                            Grip::Volume => i.volume = f,
                        }
                    }
                    if g == Grip::Seek {
                        push(Event::Seek(f));
                    }
                    repaint(hwnd);
                    return 0;
                }
                match button_at(hwnd, x, y) {
                    Some(Button::Play) => push(Event::TogglePause),
                    Some(Button::Mute) => push(Event::Mute),
                    Some(Button::Back) => push(Event::Back),
                    Some(Button::Close) => push(Event::Close),
                    None => {}
                }
                0
            }
            WM_SETCURSOR => {
                // the hand over buttons
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                ScreenToClient(hwnd, &mut pt);
                if (lp & 0xffff) as u32 == HTCLIENT && (button_at(hwnd, pt.x, pt.y).is_some() || grip_at(hwnd, pt.x, pt.y).is_some()) {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_HAND));
                    return 1;
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_KEYDOWN => {
                match wp as u16 {
                    VK_SPACE => push(Event::TogglePause),
                    VK_ESCAPE => push(Event::Back),
                    VK_LEFT => push(Event::SeekBy(-10.0)),
                    VK_RIGHT => push(Event::SeekBy(10.0)),
                    VK_UP => push(Event::VolumeBy(5.0)),
                    VK_DOWN => push(Event::VolumeBy(-5.0)),
                    0x4D => push(Event::Mute), // M
                    0x50 => push(Event::Back), // P, as in the app
                    _ => {}
                }
                0
            }
            WM_SIZE => {
                layout(hwnd);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_EXITSIZEMOVE => {
                let mut r: RECT = std::mem::zeroed();
                GetWindowRect(hwnd, &mut r);
                push(Event::Moved([r.left, r.top, r.right - r.left, r.bottom - r.top]));
                0
            }
            WM_GETMINMAXINFO => {
                let mm = &mut *(lp as *mut MINMAXINFO);
                mm.ptMinTrackSize = POINT { x: px(hwnd, 240), y: px(hwnd, 135 + BAR) };
                0
            }
            WM_CLOSE => {
                push(Event::Close);
                0
            }
            WM_TIMER => 0,
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe fn paint(hwnd: HWND) {
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let screen = BeginPaint(hwnd, &mut ps);
        // (drawn aside and copied over in one go: it doesn't flicker while a slider moves)
        let (w, bar_h) = (client(hwnd).0, px(hwnd, BAR));
        let at = client(hwnd).1 - bar_h;
        let (top, h) = (0, bar_h);
        let dc = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w.max(1), h.max(1));
        let was = SelectObject(dc, bmp as _);
        let bg = CreateSolidBrush(0x0021_2121);
        let bar = RECT { left: 0, top, right: w, bottom: h };
        FillRect(dc, &bar, bg);
        DeleteObject(bg as _);
        let mut info = INFO.lock().unwrap().clone().unwrap_or_default();
        let held = *DRAG.lock().unwrap();
        match held {
            Some((Grip::Seek, f)) => {
                info.part = f;
                info.status = format!("{} / {}", crate::watch::clock(f as f64 * info.duration), crate::watch::clock(info.duration));
            }
            Some((Grip::Volume, f)) => info.volume = f,
            None => {}
        }
        // a track, filled up to where it is, with a knob
        let slide = |l: i32, r: i32, y: i32, thick: i32, part: f32, color: u32, knob: i32| {
            let x = l + ((r - l) as f32 * part.clamp(0.0, 1.0)).round() as i32;
            for (a, b, c) in [(l, r, 0x0055_5050), (l, x, color)] {
                let br = CreateSolidBrush(c);
                FillRect(dc, &RECT { left: a, top: y, right: b, bottom: y + thick }, br);
                DeleteObject(br as _);
            }
            if knob > 0 {
                let (br, pen) = (CreateSolidBrush(color), GetStockObject(NULL_PEN));
                let old = (SelectObject(dc, br as _), SelectObject(dc, pen));
                let cy = y + thick / 2;
                Ellipse(dc, x - knob, cy - knob, x + knob + 1, cy + knob + 1);
                SelectObject(dc, old.0);
                SelectObject(dc, old.1);
                DeleteObject(br as _);
            }
        };
        SetBkMode(dc, TRANSPARENT as _);
        let icons = font(hwnd, "Segoe Fluent Icons", 16, 400);
        let text = font(hwnd, "Segoe UI", 13, 600);
        let small = font(hwnd, "Segoe UI", 12, 400);
        let draw = |f: HFONT, s: &str, mut r: RECT, color: u32, flags: u32| {
            if s.is_empty() || r.right <= r.left {
                return;
            }
            SelectObject(dc, f as _);
            SetTextColor(dc, color);
            // null-terminated: an empty or unterminated buffer crashes DrawTextW
            let s = wide(s);
            DrawTextW(dc, s.as_ptr(), -1, &mut r, flags | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        };
        let [(_, pl, pr), (_, ml, mr), (_, bl, br), (_, cl, cr)] = buttons(hwnd);
        let white = 0x00ff_ffff;
        let a = crate::theme::pal(true).accent;
        let accent = u32::from_le_bytes([a.r(), a.g(), a.b(), 0]);
        if let Some((l, r)) = track(hwnd, Grip::Seek) {
            let seeking = matches!(held, Some((Grip::Seek, _)));
            slide(l, r, px(hwnd, 4), px(hwnd, 3), info.part, accent, if info.can_seek { px(hwnd, if seeking { 5 } else { 4 }) } else { 0 });
        }
        // (the rest sits a little lower, clear of the seek bar)
        let top = px(hwnd, 7);
        let vol = track(hwnd, Grip::Volume);
        if let Some((l, r)) = vol {
            slide(l, r, (top + h) / 2 - px(hwnd, 1), px(hwnd, 3), info.volume, white, px(hwnd, 5));
        }
        draw(icons, if info.volume <= 0.0 { "\u{E74F}" } else { "\u{E767}" }, RECT { left: ml, top, right: mr, bottom: h }, white, DT_CENTER);
        draw(icons, if info.paused { "\u{E768}" } else { "\u{E769}" }, RECT { left: pl, top, right: pr, bottom: h }, white, DT_CENTER);
        draw(icons, "\u{E73F}", RECT { left: bl, top, right: br, bottom: h }, white, DT_CENTER);
        draw(icons, "\u{E711}", RECT { left: cl, top, right: cr, bottom: h }, white, DT_CENTER);
        // title, and time at the right of it
        let mid = RECT { left: vol.map_or(mr + px(hwnd, 4), |v| v.1 + px(hwnd, 14)), top, right: bl - px(hwnd, 8), bottom: h };
        let mut sz: SIZE = std::mem::zeroed();
        SelectObject(dc, small as _);
        let st = wide(&info.status);
        if !info.status.is_empty() {
            GetTextExtentPoint32W(dc, st.as_ptr(), st.len() as i32 - 1, &mut sz);
        }
        let status_w = if mid.right - mid.left > sz.cx + px(hwnd, 80) { sz.cx } else { 0 };
        if status_w > 0 {
            draw(small, &info.status, RECT { left: mid.right - status_w, ..mid }, 0x00aa_aaaa, DT_RIGHT);
        }
        draw(text, &info.title, RECT { right: mid.right - status_w - px(hwnd, 10), ..mid }, white, DT_LEFT | DT_END_ELLIPSIS);
        BitBlt(screen, 0, at, w, h, dc, 0, 0, SRCCOPY);
        SelectObject(dc, was);
        DeleteDC(dc);
        // (what's still selected can't be deleted: after the DC)
        for o in [bmp as HGDIOBJ, icons as _, text as _, small as _] {
            DeleteObject(o);
        }
        EndPaint(hwnd, &ps);
    }
}

unsafe fn font(hwnd: HWND, face: &str, size: i32, weight: i32) -> HFONT {
    let face = wide(face);
    unsafe { CreateFontW(-px(hwnd, size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as _, 0, 0, CLEARTYPE_QUALITY as _, 0, face.as_ptr()) }
}
