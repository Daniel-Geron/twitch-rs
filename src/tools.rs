//! Finding the helper programs: mpv plays the video, yt-dlp reads a browser's cookies (only
//! for signing in), ffmpeg puts downloads in an MP4. And folders.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const NO_WINDOW: u32 = 0x0800_0000;

fn search(name: &str, extra: &[PathBuf]) -> Option<PathBuf> {
    // next to twitch-rs.exe first (portable setup), then the usual install places, then PATH
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        dirs.push(d.join("bin"));
        dirs.push(d);
    }
    dirs.extend(extra.iter().cloned());
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

pub fn mpv() -> Option<&'static Path> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| {
        let pf = |v: &str| std::env::var_os(v).map(PathBuf::from);
        let mut extra = vec![];
        for base in [pf("ProgramFiles"), pf("ProgramFiles(x86)"), pf("LOCALAPPDATA").map(|p| p.join("Programs"))].into_iter().flatten() {
            extra.push(base.join("MPV Player"));
            extra.push(base.join("mpv"));
        }
        if let Some(scoop) = pf("USERPROFILE").map(|p| p.join("scoop").join("apps").join("mpv").join("current")) {
            extra.push(scoop);
        }
        search("mpv.exe", &extra)
    })
    .as_deref()
}

pub fn ytdlp() -> Option<&'static Path> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| search("yt-dlp.exe", &[])).as_deref()
}

pub fn ffmpeg() -> Option<&'static Path> {
    static P: OnceLock<Option<PathBuf>> = OnceLock::new();
    P.get_or_init(|| search("ffmpeg.exe", &[])).as_deref()
}

/// One of the folders Windows keeps for the user. They may have moved it to another disk, so it
/// isn't always the one with that name in their user folder.
fn known_folder(id: &windows_sys::core::GUID, name: &str) -> PathBuf {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};
    // (tests stay out of the real ones)
    if !cfg!(test) {
        let mut p: *mut u16 = std::ptr::null_mut();
        // SAFETY: on success it's a text that ends in a zero and is ours to free
        let found = unsafe {
            let ok = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p) >= 0 && !p.is_null();
            let path = ok.then(|| {
                let n = (0..).take_while(|&i| *p.add(i) != 0).count();
                PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, n)))
            });
            CoTaskMemFree(p as *const _);
            path
        };
        if let Some(d) = found.filter(|d| d.is_absolute()) {
            return d;
        }
    }
    std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join(name)
}

pub fn downloads_dir() -> PathBuf {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Downloads, "Downloads")
}

pub fn pictures_dir() -> PathBuf {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Pictures, "Pictures")
}

/// Opens Explorer with the file selected.
pub fn show_in_folder(path: &Path) {
    use std::os::windows::process::CommandExt;
    let windows = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    // (quoted by hand: Explorer wants the quotes after the comma)
    let _ = std::process::Command::new(windows.join("explorer.exe")).raw_arg(format!("/select,\"{}\"", path.display())).spawn();
}

/// Bytes free for us on the disk a folder is on.
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let d: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(d.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

/// Puts a file in the Recycle Bin. Windows asks first only when it can't keep it there
/// (Ok(false): they said no).
pub fn recycle(path: &Path, owner: isize) -> Result<bool, ()> {
    use windows_sys::Win32::UI::Shell::*;
    // (the shell wants backslashes, and a list that ends with an empty name)
    let from: Vec<u16> = path.to_string_lossy().replace('/', "\\").encode_utf16().chain([0, 0]).collect();
    // the player may still be letting go of it
    for _ in 0..12 {
        let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
        op.hwnd = owner as _;
        op.wFunc = FO_DELETE;
        op.pFrom = from.as_ptr();
        op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING) as u16;
        let r = unsafe { SHFileOperationW(&mut op) };
        if !path.exists() {
            return Ok(true);
        }
        if r == 0 || op.fAnyOperationsAborted != 0 {
            return Ok(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    Err(())
}

/// Windows' own window for picking a folder.
pub fn pick_folder(from: &Path, owner: isize) -> Option<PathBuf> {
    use winit::raw_window_handle::*;
    struct Owner(std::num::NonZeroIsize);
    impl HasWindowHandle for Owner {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(Win32WindowHandle::new(self.0))) })
        }
    }
    impl HasDisplayHandle for Owner {
        fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
            Ok(DisplayHandle::windows())
        }
    }
    let mut d = rfd::FileDialog::new().set_title("Where downloads are saved").set_directory(from);
    if let Some(w) = std::num::NonZeroIsize::new(owner) {
        d = d.set_parent(&Owner(w));
    }
    d.pick_folder()
}
