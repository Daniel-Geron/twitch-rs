//! Twitch chat: IRC over TLS. Reading needs no account; messages you send go through the web
//! API (`tw::send_chat`), so they come back here like everyone else's.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub id: String,
    pub name: String,
    pub text: String,
}

/// A chat message (or a notice, when `login` is empty).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Msg {
    pub id: String,
    pub user_id: String,
    pub login: String,
    pub name: String,
    pub color: Option<[u8; 3]>,
    /// (set, version)
    pub badges: Vec<(String, String)>,
    /// Twitch emotes in `text`: (from, to, id), in characters
    pub emotes: Vec<(usize, usize, String)>,
    pub text: String,
    pub reply: Option<Reply>,
    /// sent with /me
    pub action: bool,
    /// what happened, for subscriptions, raids, announcements…
    pub system: String,
    /// their first message here
    pub first: bool,
    pub bits: u32,
    /// unix ms
    pub ts: i64,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Message(Box<Msg>),
    /// everything from this login (empty: everyone), and how long the timeout is (0: a ban)
    ClearUser(String, u64),
    ClearMessage(String),
    /// a chat rule and its value ("slow", 30)
    Rule(String, i64),
    Notice(String),
    Connected,
    Lost,
}

pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let v = u32::from_str_radix(s.strip_prefix('#').filter(|h| h.len() == 6)?, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some(':') => out.push(';'),
            Some('n' | 'r') => out.push(' '),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

/// One line of IRC, as an event (`None`: nothing we show).
/// The notices that only repeat a change of the room's rules.
const ROOM_MODES: [&str; 11] = ["slow_on", "slow_off", "followers_on", "followers_on_zero", "followers_off", "subs_on", "subs_off", "emote_only_on", "emote_only_off", "r9k_on", "r9k_off"];

fn parse(line: &str) -> Option<Event> {
    let (tags, rest) = match line.strip_prefix('@') {
        Some(l) => l.split_once(' ')?,
        None => ("", line),
    };
    let tag = |k: &str| tags.split(';').find_map(|t| t.split_once('=').filter(|(n, _)| *n == k).map(|(_, v)| v)).unwrap_or("");
    let (from, rest) = match rest.strip_prefix(':') {
        Some(r) => r.split_once(' ')?,
        None => ("", rest),
    };
    let (head, text) = match rest.split_once(" :") {
        Some((h, t)) => (h, t),
        None => (rest, ""),
    };
    match head.split(' ').next()? {
        "PRIVMSG" | "USERNOTICE" => {
            let action = text.strip_prefix("\u{1}ACTION ").map(|t| t.trim_end_matches('\u{1}'));
            let login = if from.contains('!') { from.split('!').next().unwrap_or("").to_string() } else { tag("login").to_string() };
            let name = unescape(tag("display-name"));
            let reply = (!tag("reply-parent-msg-id").is_empty()).then(|| Reply {
                id: tag("reply-parent-msg-id").to_string(),
                name: unescape(tag("reply-parent-display-name")),
                text: unescape(tag("reply-parent-msg-body")),
            });
            let mut emotes: Vec<(usize, usize, String)> = vec![];
            for e in tag("emotes").split('/') {
                let Some((id, spans)) = e.split_once(':') else { continue };
                for sp in spans.split(',') {
                    if let Some((a, b)) = sp.split_once('-').and_then(|(a, b)| Some((a.parse().ok()?, b.parse::<usize>().ok()?))) {
                        emotes.push((a, b + 1, id.to_string()));
                    }
                }
            }
            emotes.sort();
            Some(Event::Message(Box::new(Msg {
                id: tag("id").to_string(),
                user_id: tag("user-id").to_string(),
                name: if name.is_empty() { login.clone() } else { name },
                login,
                color: parse_color(tag("color")),
                badges: tag("badges").split(',').filter_map(|b| b.split_once('/')).map(|(a, b)| (a.to_string(), b.to_string())).collect(),
                emotes,
                text: action.unwrap_or(text).to_string(),
                reply,
                action: action.is_some(),
                system: unescape(tag("system-msg")),
                first: tag("first-msg") == "1",
                bits: tag("bits").parse().unwrap_or(0),
                ts: tag("tmi-sent-ts").parse().unwrap_or(0),
            })))
        }
        "CLEARCHAT" => Some(Event::ClearUser(text.to_string(), tag("ban-duration").parse().unwrap_or(0))),
        "CLEARMSG" => Some(Event::ClearMessage(tag("target-msg-id").to_string())),
        // (a room's rules changing come as ROOMSTATE too, which says it already)
        "NOTICE" if ROOM_MODES.contains(&tag("msg-id")) => None,
        "NOTICE" => Some(Event::Notice(text.to_string())),
        "ROOMSTATE" => {
            // (one rule when it changes, all of them on joining)
            let rule = ["slow", "followers-only", "subs-only", "emote-only", "r9k"].iter().filter(|k| !tag(k).is_empty()).collect::<Vec<_>>();
            match rule.as_slice() {
                [k] => Some(Event::Rule(k.to_string(), tag(k).parse().unwrap_or(0))),
                _ => None,
            }
        }
        "366" => Some(Event::Connected),
        _ => None,
    }
}

/// A connection to a channel's chat; it ends when this is dropped.
pub struct Chat {
    stop: Arc<AtomicBool>,
}

impl Drop for Chat {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Chat {
    /// `send` gets everything that happens, in batches; it runs on the connection's thread.
    pub fn join(login: &str, account: Option<(String, String)>, send: impl Fn(Vec<Event>) + Send + 'static) -> Chat {
        let stop = Arc::new(AtomicBool::new(false));
        let (s2, login) = (stop.clone(), login.to_string());
        std::thread::spawn(move || {
            let mut wait = 1;
            let mut account = account;
            while !s2.load(Ordering::Relaxed) {
                let since = Instant::now();
                let end = run(&login, account.as_ref(), &s2, &send);
                if account.is_some() && end.is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied) {
                    // Twitch doesn't take the sign-in (any more): read without it
                    account = None;
                    continue;
                }
                if s2.load(Ordering::Relaxed) {
                    return;
                }
                send(vec![Event::Lost]);
                // longer and longer between tries, unless the last one held for a while
                wait = if since.elapsed() > Duration::from_secs(60) { 1 } else { (wait * 2).min(30) };
                for _ in 0..wait * 5 {
                    std::thread::sleep(Duration::from_millis(200));
                    if s2.load(Ordering::Relaxed) {
                        return;
                    }
                }
            }
        });
        Chat { stop }
    }
}

fn tls() -> Arc<rustls::ClientConfig> {
    static C: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let c = rustls::ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().expect("TLS versions");
        Arc::new(c.with_root_certificates(roots).with_no_client_auth())
    })
    .clone()
}

fn run(login: &str, account: Option<&(String, String)>, stop: &AtomicBool, send: &impl Fn(Vec<Event>)) -> std::io::Result<()> {
    const HOST: &str = "irc.chat.twitch.tv";
    let other = |e: &str| std::io::Error::other(e.to_string());
    let tcp = TcpStream::connect((HOST, 6697))?;
    tcp.set_nodelay(true)?;
    tcp.set_read_timeout(Some(Duration::from_millis(500)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(10)))?;
    let name = rustls::pki_types::ServerName::try_from(HOST).map_err(|_| other("name"))?;
    let conn = rustls::ClientConnection::new(tls(), name).map_err(|e| other(&e.to_string()))?;
    let mut s = rustls::StreamOwned::new(conn, tcp);
    let (nick, pass) = match account {
        Some((n, t)) if !n.is_empty() => (n.clone(), format!("oauth:{t}")),
        _ => (format!("justinfan{}", 10_000 + std::process::id() % 80_000), "x".into()),
    };
    // (the handshake: a read timeout inside it only means "not yet")
    let hello = format!("CAP REQ :twitch.tv/tags twitch.tv/commands\r\nPASS {pass}\r\nNICK {nick}\r\nJOIN #{login}\r\n");
    let start = Instant::now();
    while s.conn.is_handshaking() {
        match s.conn.complete_io(&mut s.sock) {
            Ok(_) => {}
            Err(e) if quiet(&e) && start.elapsed() < Duration::from_secs(15) && !stop.load(Ordering::Relaxed) => {}
            Err(e) => return Err(e),
        }
    }
    s.write_all(hello.as_bytes())?;
    s.flush()?;
    let mut buf: Vec<u8> = vec![];
    let mut part = [0u8; 16_384];
    let (mut heard, mut asked) = (Instant::now(), false);
    loop {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        match s.read(&mut part) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                buf.extend_from_slice(&part[..n]);
                (heard, asked) = (Instant::now(), false);
            }
            Err(e) if quiet(&e) => {
                if heard.elapsed() > Duration::from_secs(90) {
                    return Ok(()); // the connection died quietly
                }
                if heard.elapsed() > Duration::from_secs(60) && !asked {
                    asked = true;
                    s.write_all(b"PING :twitch-rs\r\n")?;
                }
                continue;
            }
            Err(e) => return Err(e),
        }
        let mut events = vec![];
        while let Some(i) = buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end_matches(['\r', '\n']);
            if let Some(p) = line.strip_prefix("PING") {
                s.write_all(format!("PONG{p}\r\n").as_bytes())?;
            } else if line.contains(" RECONNECT") && line.starts_with(":tmi.twitch.tv RECONNECT") {
                return Ok(());
            } else if line.starts_with(":tmi.twitch.tv NOTICE * :") && account.is_some() {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            } else if let Some(e) = parse(line) {
                events.push(e);
            }
        }
        if !events.is_empty() && !stop.load(Ordering::Relaxed) {
            send(events);
        }
    }
}

fn quiet(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(l: &str) -> Msg {
        match parse(l) {
            Some(Event::Message(m)) => *m,
            e => panic!("{e:?}"),
        }
    }

    #[test]
    fn a_message() {
        let m = msg("@badges=moderator/1,subscriber/24;color=#FF0000;display-name=Some\\sOne;emotes=25:0-4,10-14/1902:6-8;first-msg=1;id=abc;tmi-sent-ts=1700000000000;user-id=7 :someone!someone@someone.tmi.twitch.tv PRIVMSG #chan :Kappa abc Kappa : hi");
        assert_eq!((m.login.as_str(), m.name.as_str(), m.text.as_str()), ("someone", "Some One", "Kappa abc Kappa : hi"));
        assert_eq!(m.badges, [("moderator".to_string(), "1".to_string()), ("subscriber".into(), "24".into())]);
        assert_eq!(m.emotes, [(0, 5, "25".to_string()), (6, 9, "1902".into()), (10, 15, "25".into())]);
        assert_eq!(m.color, Some([255, 0, 0]));
        assert!(m.first);
    }

    #[test]
    fn actions_replies_and_notices() {
        let m = msg("@id=1;reply-parent-msg-id=0;reply-parent-display-name=A;reply-parent-msg-body=x\\sy\\:z :b!b@b PRIVMSG #c :\u{1}ACTION waves\u{1}");
        assert!(m.action && m.text == "waves");
        assert_eq!(m.reply.unwrap().text, "x y;z");
        let m = msg("@login=bob;system-msg=Bob\\ssubscribed!;id=2 :tmi.twitch.tv USERNOTICE #c");
        assert_eq!((m.login.as_str(), m.system.as_str(), m.text.as_str()), ("bob", "Bob subscribed!", ""));
    }

    #[test]
    fn moderation() {
        assert_eq!(parse("@ban-duration=600 :tmi.twitch.tv CLEARCHAT #c :bob"), Some(Event::ClearUser("bob".into(), 600)));
        assert_eq!(parse("@target-msg-id=x :tmi.twitch.tv CLEARMSG #c :text"), Some(Event::ClearMessage("x".into())));
        assert_eq!(parse("@slow=30 :tmi.twitch.tv ROOMSTATE #c"), Some(Event::Rule("slow".into(), 30)));
        assert_eq!(parse("@emote-only=0;slow=0 :tmi.twitch.tv ROOMSTATE #c"), None);
        assert_eq!(parse("@msg-id=subs_off :tmi.twitch.tv NOTICE #c :This room is no longer in subscribers-only mode."), None);
        assert_eq!(parse("@msg-id=msg_banned :tmi.twitch.tv NOTICE #c :You are banned."), Some(Event::Notice("You are banned.".into())));
    }
}
