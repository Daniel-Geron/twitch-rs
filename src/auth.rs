//! Optional sign-in: your Twitch session, copied from a browser where you're signed in (via
//! yt-dlp's cookie reader). With it you get the channels you follow, your emotes, and you can
//! chat. It stays in %APPDATA%\twitch-rs\account.json and is only ever sent to Twitch.

use serde::{Deserialize, Serialize};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Account {
    token: String,
    login: String,
    browser: String,
}

static ACCOUNT: RwLock<Option<Account>> = RwLock::new(None);

fn file() -> std::path::PathBuf {
    crate::store::data_dir().join("account.json")
}

fn token_ok(t: &str) -> bool {
    (20..=100).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// The session token and login name from a Netscape cookie file (twitch.tv's cookies only).
fn parse(text: &str) -> Option<(String, String)> {
    let (mut token, mut login) = (None, None);
    for line in text.lines() {
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 || !(f[0] == "twitch.tv" || f[0].ends_with(".twitch.tv")) {
            continue;
        }
        match f[5] {
            "auth-token" if token_ok(f[6]) => token = Some(f[6].to_string()),
            "login" if crate::tw::is_login(f[6]) => login = Some(f[6].to_string()),
            _ => {}
        }
    }
    Some((token?, login.unwrap_or_default()))
}

pub fn load() {
    // testing only: shows what you get signed in, without an account
    if let Ok(login) = std::env::var("TW_TEST_ACCOUNT") {
        *ACCOUNT.write().unwrap() = Some(Account { login, ..Default::default() });
        return;
    }
    let a = std::fs::read(file()).ok().and_then(|b| serde_json::from_slice::<Account>(&b).ok());
    *ACCOUNT.write().unwrap() = a.filter(|a| token_ok(&a.token));
}

pub fn token() -> Option<String> {
    ACCOUNT.read().unwrap().as_ref().map(|a| a.token.clone()).filter(|t| !t.is_empty())
}

pub fn signed_in() -> bool {
    ACCOUNT.read().unwrap().is_some()
}

pub fn login() -> String {
    ACCOUNT.read().unwrap().as_ref().map(|a| a.login.clone()).unwrap_or_default()
}

pub fn sign_out() {
    *ACCOUNT.write().unwrap() = None;
    let _ = std::fs::remove_file(file());
}

static EXPIRED: AtomicBool = AtomicBool::new(false);

/// Twitch doesn't accept this token any more (signed out or a new password there).
pub fn expired(old: &str) {
    if token().as_deref() == Some(old) {
        sign_out();
        EXPIRED.store(true, Ordering::Relaxed);
    }
}

/// Whether that happened since last asked.
pub fn take_expired() -> bool {
    EXPIRED.swap(false, Ordering::Relaxed)
}

/// Deletes the file however the function ends: it briefly holds the browser's cookies.
struct Temp(std::path::PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Copies the Twitch session of a browser where you're signed in.
pub fn sign_in(browser: &str) -> Result<(), String> {
    let exe = crate::tools::ytdlp().ok_or("Signing in needs yt-dlp (winget install yt-dlp.yt-dlp).")?;
    let tmp = Temp(std::env::temp_dir().join(format!("twitch-rs-{}.txt", std::process::id())));
    let out = Command::new(exe)
        .args(["--ignore-config", "--cookies-from-browser", browser, "--cookies"])
        .arg(&tmp.0)
        // (a local address nothing listens on: yt-dlp only has to read the cookies)
        .args(["--no-warnings", "--retries", "0", "--extractor-retries", "0", "--socket-timeout", "2", "http://127.0.0.1:9/"])
        .stdin(Stdio::null())
        .creation_flags(crate::tools::NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&tmp.0).unwrap_or_default();
    let Some((token, login)) = parse(&text) else {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("DPAPI") || err.contains("decrypt") || err.contains("Could not copy") {
            return Err(format!("Couldn't read {browser}'s cookies (Chromium browsers encrypt them). Use Firefox."));
        }
        if err.contains("could not find") {
            return Err(format!("{browser} doesn't seem to be installed."));
        }
        return Err(format!("You don't seem to be signed in to Twitch in {browser}."));
    };
    let a = Account { token, login, browser: browser.to_string() };
    std::fs::write(file(), serde_json::to_vec(&a).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    *ACCOUNT.write().unwrap() = Some(a);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_twitchs_cookies() {
        let t = "# Netscape\n.twitch.tv\tTRUE\t/\tTRUE\t0\tauth-token\tabcdefghij0123456789abcdefghij\n#HttpOnly_.twitch.tv\tTRUE\t/\tTRUE\t0\tlogin\tsome_one\n.evil.tv\tTRUE\t/\tTRUE\t0\tauth-token\tzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz\n";
        assert_eq!(parse(t), Some(("abcdefghij0123456789abcdefghij".into(), "some_one".into())));
        assert_eq!(parse(".nottwitch.tv\tTRUE\t/\tTRUE\t0\tauth-token\tabcdefghij0123456789abcdefghij\n"), None);
    }
}
