//! Finding the helper programs: mpv plays the video, yt-dlp reads a browser's cookies (only
//! for signing in).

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
