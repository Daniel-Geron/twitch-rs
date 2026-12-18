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

pub fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads")).unwrap_or_else(|| PathBuf::from("."))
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
