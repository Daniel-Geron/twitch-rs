//! Chat: what Twitch, BetterTTV and FrankerFaceZ show, drawn by ourselves. Only the messages
//! on screen are laid out, so a busy chat costs about as much as a quiet one. Live chat comes
//! from `irc`, a recording's from `tw::replay`.

use crate::anim::{Filter, Sprites};
use crate::bidi;
use crate::emotes::{self, Badge, Emote, From, Globals, Index, fx};
use crate::irc::{self, Event, Msg};
use crate::store::{Animate, Deleted, Settings};
use crate::theme::{self, Pal, bold, font};
use crate::tw::{self, Badges, EmoteGroups, Replayed};
use egui::{Color32, FontId, Painter, Rect, Vec2, pos2, vec2};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;

/// Messages kept; scrolled up, more (so what you're reading isn't taken away).
const KEEP: usize = 500;
const KEEP_HELD: usize = 2000;

const BOTS: [&str; 10] = ["nightbot", "streamelements", "streamlabs", "moobot", "fossabot", "wizebot", "sery_bot", "soundalerts", "botrixoficial", "stay_hydrated_bot"];

// ------------------------------------------------------------------ words

#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub url: String,
    pub name: String,
    pub from: From,
    pub effect: u32,
    pub by: String,
}

impl Layer {
    fn of(e: &Emote) -> Layer {
        Layer { url: e.url.clone(), name: e.name.clone(), from: e.from, effect: 0, by: e.by.clone() }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Word(String),
    /// the text, and where it goes
    Link(String, String),
    Mention(String),
    /// an emote, and what's on top of it
    Emote(Vec<Layer>),
}

/// A word as a web address, if it is one.
fn link(word: &str) -> Option<String> {
    let w = word.trim_end_matches(['.', ',', '!', '?', ')', ']', ';', '"', '\'']);
    let w = w.trim_start_matches(['(', '[', '"', '\'']);
    if let Some(rest) = w.strip_prefix("https://").or_else(|| w.strip_prefix("http://")) {
        return (rest.contains('.') && rest.len() > 3).then(|| w.to_string());
    }
    let host = w.split(['/', '?', '#']).next()?;
    let (name, tld) = host.rsplit_once('.')?;
    const TLDS: [&str; 34] = [
        "com", "net", "org", "tv", "gg", "io", "be", "co", "me", "ly", "dev", "app", "gov", "edu", "il", "uk", "de", "fr", "es", "it", "eu", "us", "ca", "au", "nl", "se", "ru", "jp", "info", "live", "store", "shop", "fm", "gl",
    ];
    let ok = !name.is_empty() && name.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    (ok && TLDS.contains(&tld.to_ascii_lowercase().as_str())).then(|| format!("https://{w}"))
}

/// Builds the list of words, links, mentions and emotes.
struct Splitter<'a> {
    index: &'a Index,
    modifiers: bool,
    effects: bool,
    /// BetterTTV's modifiers seen so far, waiting for their emote
    pending: Vec<(String, u32)>,
    out: Vec<Tok>,
}

impl Splitter<'_> {
    fn flush(&mut self) {
        self.out.extend(self.pending.drain(..).map(|(w, _)| Tok::Word(w)));
    }

    fn emote(&mut self, mut l: Layer) {
        l.effect = self.pending.drain(..).fold(0, |a, (_, f)| a | f);
        self.out.push(Tok::Emote(vec![l]));
    }

    fn word(&mut self, w: &str) {
        if let Some(f) = emotes::bttv_modifier(w).filter(|_| self.modifiers) {
            self.pending.push((w.to_string(), f));
            return;
        }
        if let Some(e) = self.index.get(w) {
            // FrankerFaceZ's modifiers and everyone's overlays go on the emote before them
            if let (true, Some(Tok::Emote(l))) = (self.pending.is_empty(), self.out.last_mut()) {
                if e.effect != 0 {
                    if self.effects {
                        l[0].effect |= e.effect;
                    }
                    return;
                }
                if e.overlay {
                    l.push(Layer::of(e));
                    return;
                }
            }
            self.emote(Layer::of(e));
            return;
        }
        self.flush();
        self.out.push(if let Some(u) = link(w) {
            Tok::Link(w.to_string(), u)
        } else if w.strip_prefix('@').is_some_and(|n| tw::is_login(n.trim_end_matches([',', ':', '.', '!', '?']))) {
            Tok::Mention(w.to_string())
        } else {
            Tok::Word(w.to_string())
        });
    }

    fn words(&mut self, chars: &[char]) {
        // (other chat programs add invisible characters, so the same message can be sent twice)
        let text: String = chars.iter().filter(|c| !matches!(**c, '\u{34f}' | '\u{e0000}'..='\u{e0fff}')).collect();
        for w in text.split(' ').filter(|w| !w.is_empty()) {
            self.word(w);
        }
    }
}

/// Splits a message into words, links, mentions and emotes (with their modifiers applied).
pub fn tokens(m: &Msg, index: &Index, modifiers: bool, effects: bool) -> Vec<Tok> {
    let chars: Vec<char> = m.text.chars().collect();
    let mut s = Splitter { index, modifiers, effects, pending: vec![], out: vec![] };
    let mut at = 0;
    for (a, b, id) in &m.emotes {
        let (a, b) = ((*a).min(chars.len()), (*b).min(chars.len()));
        if a < at || a >= b {
            continue;
        }
        s.words(&chars[at..a]);
        let name = chars[a..b].iter().collect();
        s.emote(Layer { url: emotes::twitch_url(id), name, from: From::Twitch, effect: 0, by: String::new() });
        at = b;
    }
    s.words(&chars[at..]);
    s.flush();
    s.out
}

// ------------------------------------------------------------------ layout

#[derive(Clone, Debug)]
pub enum What {
    Text(String, Color32, FontId),
    /// who and what a message answers, cut off at the end of the line
    Reply(String),
    Link(String, String),
    Name(String, Color32),
    Emote(Vec<Layer>),
    Badge(Arc<Badge>),
}

/// Something at a place in a message.
#[derive(Clone, Debug)]
pub struct Run {
    pub r: Rect,
    pub what: What,
}

#[derive(Clone, Debug, Default)]
struct Laid {
    width: f32,
    generation: u64,
    /// `Sprites::sized` when it was laid out with a guessed emote size
    guessed: Option<u64>,
    h: f32,
    runs: Vec<Run>,
}

pub struct Line {
    pub seq: u64,
    pub msg: Msg,
    pub deleted: bool,
    /// it's about you, or has a word you watch for
    pub marked: bool,
    /// BetterTTV's split chat: every other message has a shade
    odd: bool,
    laid: Laid,
}

/// A thing in a row.
struct Piece {
    w: f32,
    h: f32,
    /// (the space between two others is nothing)
    what: Option<What>,
    /// which bytes of what's said it is
    at: Range<usize>,
}

/// Where the words of a message go.
struct Flow<'a> {
    measure: &'a dyn Fn(&str, &FontId) -> Vec2,
    width: f32,
    x: f32,
    y: f32,
    row_h: f32,
    /// the time, badges and name: in front of the first row, whatever its direction
    head: Vec<Piece>,
    row: Vec<Piece>,
    /// the rows before this one
    rows: Vec<(Vec<Piece>, Vec<Piece>)>,
    /// what's said, and whether that goes from right to left
    said: String,
    rtl: bool,
    runs: Vec<Run>,
}

/// What an emote is among the words: a sign.
const SIGN: &str = "\u{fffc}";
/// What a link and a mention are: a word that goes from left to right.
const WORD: &str = "a";

impl Flow<'_> {
    fn push_head(&mut self, w: f32, h: f32, what: What, gap: f32) {
        if !self.head.is_empty() {
            self.head.push(Piece { w: gap, h: 0.0, what: None, at: 0..0 });
            self.x += gap;
        }
        self.head.push(Piece { w, h, what: Some(what), at: 0..0 });
        self.x += w;
    }

    /// `said`: the word, or what it is among them.
    fn push(&mut self, w: f32, h: f32, what: What, said: &str, gap: f32) {
        if self.x > 0.0 && self.x + gap + w > self.width {
            self.next_row();
        }
        if gap > 0.0 {
            let from = self.said.len();
            if from > 0 {
                self.said.push(' ');
            }
            if self.x > 0.0 {
                let space = Piece { w: gap, h: 0.0, what: None, at: from..self.said.len() };
                if self.row.is_empty() { self.head.push(space) } else { self.row.push(space) }
                self.x += gap;
            }
        }
        let from = self.said.len();
        self.said.push_str(said);
        self.row.push(Piece { w, h, what: Some(what), at: from..self.said.len() });
        self.x += w;
    }

    fn next_row(&mut self) {
        self.rows.push((std::mem::take(&mut self.head), std::mem::take(&mut self.row)));
        self.x = 0.0;
    }

    /// Puts every row's pieces in the order they're seen in. (Which that is takes all that's said:
    /// a number after an English word goes with it, a "!" after a Hebrew one doesn't always.)
    fn end(&mut self) {
        if !self.row.is_empty() || !self.head.is_empty() {
            self.next_row();
        }
        let said = std::mem::take(&mut self.said);
        let order = bidi::Order::new(&said, self.rtl);
        for (head, row) in std::mem::take(&mut self.rows) {
            let h = row.iter().chain(&head).map(|p| p.h).fold(self.row_h, f32::max);
            let mut x = 0.0;
            let mut put = |x: &mut f32, w: f32, tall: f32, what: Option<What>| {
                if let Some(what) = what {
                    self.runs.push(Run { r: Rect::from_min_size(pos2(*x, self.y + (h - tall) / 2.0), vec2(w, tall)), what });
                }
                *x += w;
            };
            for p in head {
                put(&mut x, p.w, p.h, p.what);
            }
            if self.rtl {
                x = (self.width - row.iter().map(|p| p.w).sum::<f32>()).max(x);
            }
            let all = row.first().map_or(0, |p| p.at.start)..row.last().map_or(0, |p| p.at.end);
            for (run, back) in order.runs(all) {
                let mut here: Vec<&Piece> = row.iter().filter(|p| p.at.start < run.end && run.start < p.at.end).collect();
                if back {
                    here.reverse();
                }
                for p in here {
                    match &p.what {
                        // (signs at a word's ends can go another way than its letters)
                        Some(What::Text(t, c, f)) if t.len() == p.at.len() => {
                            let part = &t[run.start.max(p.at.start) - p.at.start..run.end.min(p.at.end) - p.at.start];
                            let w = if part.len() == t.len() { p.w } else { (self.measure)(part, f).x };
                            let part = if back && !bidi::has_rtl(part) { bidi::reversed(part) } else { part.to_string() };
                            put(&mut x, w, p.h, Some(What::Text(part, *c, f.clone())));
                        }
                        what => put(&mut x, p.w, p.h, what.clone()),
                    }
                }
            }
            self.y += h;
        }
    }
}

/// A name color that can be read on the background (FrankerFaceZ's "adjusted" colors).
pub fn readable(c: Color32, bg: Color32) -> Color32 {
    let lum = |c: Color32| {
        let f = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    };
    let contrast = |a: Color32, b: Color32| {
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    };
    let to = if lum(bg) < 0.3 { Color32::WHITE } else { Color32::BLACK };
    let mut t = 0.0;
    while t < 1.0 {
        let k = crate::views::lerp_color(c, to, t);
        if contrast(k, bg) >= 4.6 {
            return k;
        }
        t += 0.08;
    }
    to
}

/// The color of someone who never picked one (Twitch's own list).
fn default_color(login: &str) -> Color32 {
    const C: [u32; 15] = [0xff0000, 0x0000ff, 0x008000, 0xb22222, 0xff7f50, 0x9acd32, 0xff4500, 0x2e8b57, 0xdaa520, 0xd2691e, 0x5f9ea0, 0x1e90ff, 0xff69b4, 0x8a2be2, 0x00ff7f];
    let h = login.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
    theme::hex(C[h as usize % C.len()])
}

pub fn name_color(m: &Msg, p: &Pal, adjust: bool) -> Color32 {
    let c = m.color.map(|[r, g, b]| Color32::from_rgb(r, g, b)).unwrap_or_else(|| default_color(&m.login));
    if adjust { readable(c, p.bg) } else { c }
}

// ------------------------------------------------------------------ state

/// Chat of a recording, followed as it plays.
#[derive(Default)]
struct Replay {
    vod: String,
    /// waiting to be shown
    next: VecDeque<Replayed>,
    /// ids taken in already (pages overlap)
    seen: HashSet<String>,
    /// where the next page starts
    from: f64,
    loading: bool,
    done: bool,
    /// the last playback time shown
    at: f64,
    /// counts up with every seek, so late pages of before are thrown away
    run: u64,
}

/// What the emote list or the `:` menu offers.
#[derive(Clone)]
pub struct Offer {
    pub name: String,
    pub url: String,
    pub from: &'static str,
}

/// The emote list's groups, by title.
pub type Offers = Vec<(String, Vec<Offer>)>;

#[derive(Default)]
pub struct Chat {
    pub login: String,
    pub id: String,
    conn: Option<irc::Chat>,
    pub connected: bool,
    pub lines: VecDeque<Line>,
    next_seq: u64,
    /// scrolled up: the message at the top of the view, and where its top is
    pub hold: Option<(u64, f32)>,
    /// new messages since it was scrolled up
    pub unread: usize,
    pub channel: emotes::Channel,
    pub badges: Badges,
    pub index: Index,
    /// counts up when messages must be laid out again
    generation: u64,
    look: u64,
    /// the Twitch emotes you can send
    pub mine: EmoteGroups,
    offers: Arc<Offers>,
    pub input: String,
    /// the message being answered: id, who
    pub reply: Option<(String, String)>,
    pub sent: Vec<String>,
    pub sent_at: Option<usize>,
    pub picker: bool,
    pub picker_q: String,
    /// the user card: login and name, and what's known about them
    pub card: Option<(String, String)>,
    pub card_info: Option<tw::User>,
    /// when they joined Twitch, and their followers
    pub card_since: Option<(i64, u64)>,
    /// the `:` menu's chosen row
    pub pick: usize,
    /// Tab completion going on: where the word starts, what it can be, which one it is
    pub tab: Option<(usize, Vec<String>, usize)>,
    /// rules in force: "slow" → 30
    pub rules: HashMap<String, i64>,
    replay: Option<Replay>,
    /// how far the list still has to move up for the newest messages
    slide: f32,
    arrivals: VecDeque<f64>,
    odd: bool,
    pub me: String,
}

impl Chat {
    /// Joins a live channel's chat.
    pub fn live(login: &str, id: &str, conn: irc::Chat, me: &str) -> Chat {
        Chat { login: login.into(), id: id.into(), conn: Some(conn), me: me.into(), ..Default::default() }
    }

    /// Follows the chat of a recording.
    pub fn of_video(login: &str, id: &str, vod: &str, me: &str) -> Chat {
        Chat { login: login.into(), id: id.into(), connected: true, me: me.into(), replay: Some(Replay { vod: vod.into(), at: -1000.0, ..Default::default() }), ..Default::default() }
    }

    pub fn is_live(&self) -> bool {
        self.conn.is_some()
    }

    pub fn is_replay(&self) -> bool {
        self.replay.is_some()
    }

    pub fn reindex(&mut self, g: &Globals, s: &Settings) {
        self.index = Index::build(g, &self.channel, |f| match f {
            From::Bttv => s.bttv_emotes,
            From::Ffz => s.ffz_emotes,
            From::SevenTv => s.seventv,
            From::Twitch => true,
        });
        self.generation += 1;
        self.offers = Arc::default();
    }

    /// The Twitch emotes you can send arrived.
    pub fn set_mine(&mut self, mine: EmoteGroups) {
        self.mine = mine;
        self.offers = Arc::default();
    }

    fn hidden(&self, m: &Msg, s: &Settings) -> bool {
        if !m.login.is_empty() && s.ignored.iter().any(|i| i.eq_ignore_ascii_case(&m.login)) {
            return true;
        }
        if s.hide_bots && (BOTS.contains(&m.login.as_str()) || self.channel.bots.contains(&m.login)) {
            return true;
        }
        if !m.system.is_empty() && !s.notices {
            return true;
        }
        s.blocked_words.iter().any(|w| contains_word(&m.text, w))
    }

    fn marks(&self, m: &Msg, s: &Settings) -> bool {
        if m.login.is_empty() || m.login == self.me {
            return false;
        }
        (!self.me.is_empty() && contains_word(&m.text, &self.me)) || s.highlight.iter().any(|w| contains_word(&m.text, w))
    }

    pub fn add(&mut self, m: Msg, s: &Settings, now: f64) {
        if self.hidden(&m, s) {
            return;
        }
        self.odd = !self.odd;
        self.next_seq += 1;
        let marked = self.marks(&m, s);
        self.lines.push_back(Line { seq: self.next_seq, marked, msg: m, deleted: false, odd: self.odd, laid: Laid::default() });
        self.arrivals.push_back(now);
        while self.arrivals.front().is_some_and(|t| now - t > 1.5) {
            self.arrivals.pop_front();
        }
        if self.hold.is_some() {
            self.unread += 1;
        }
        let keep = if self.hold.is_some() { KEEP_HELD } else { KEEP };
        while self.lines.len() > keep {
            self.lines.pop_front();
        }
    }

    /// A line from the app itself.
    pub fn note(&mut self, text: &str, now: f64) {
        self.add(Msg { text: text.into(), ..Default::default() }, &Settings::default(), now);
    }

    pub fn event(&mut self, e: Event, s: &Settings, now: f64) {
        match e {
            Event::Message(m) => self.add(*m, s, now),
            // (like BetterTTV, what was said stays when a moderator clears the chat)
            Event::ClearUser(login, _) if login.is_empty() => self.note("A moderator cleared the chat.", now),
            Event::ClearUser(login, _) => self.remove(s, |m| m.login == login),
            Event::ClearMessage(id) => self.remove(s, |m| m.id == id),
            Event::Rule(rule, v) => {
                let on = if rule == "followers-only" { v >= 0 } else { v > 0 };
                let text = match (rule.as_str(), on) {
                    ("slow", true) => format!("Slow mode is on: one message every {v} seconds."),
                    ("slow", false) => "Slow mode is off.".into(),
                    ("followers-only", true) => "Only followers can chat now.".into(),
                    ("followers-only", false) => "Followers-only mode is off.".into(),
                    ("subs-only", true) => "Only subscribers can chat now.".into(),
                    ("subs-only", false) => "Subscribers-only mode is off.".into(),
                    ("emote-only", true) => "Only emotes can be sent now.".into(),
                    ("emote-only", false) => "Emote-only mode is off.".into(),
                    (_, true) => "Messages must be unique now.".into(),
                    (_, false) => "Unique-chat mode is off.".into(),
                };
                if on {
                    self.rules.insert(rule, v);
                } else {
                    self.rules.remove(&rule);
                }
                self.note(&text, now);
            }
            Event::Notice(t) => self.note(&t, now),
            Event::Connected => self.connected = true,
            Event::Lost => self.connected = false,
        }
    }

    fn remove(&mut self, s: &Settings, which: impl Fn(&Msg) -> bool) {
        if s.deleted == Deleted::Hide {
            self.lines.retain(|l| !which(&l.msg));
            return;
        }
        for l in self.lines.iter_mut().filter(|l| which(&l.msg)) {
            l.deleted = true;
            l.laid.generation = u64::MAX; // (drawn differently)
        }
    }

    // -------------------------------------------------------------- a recording's chat

    /// Shows what was said up to `t` seconds in; gives what to load next: (video, from, run).
    pub fn follow(&mut self, t: f64, s: &Settings, now: f64) -> Option<(String, f64, u64)> {
        let r = self.replay.as_mut()?;
        if t < r.at - 1.0 || t > r.at + 20.0 {
            // sought: start over, with a little of what was said before
            *r = Replay { vod: std::mem::take(&mut r.vod), from: (t - 15.0).max(0.0), run: r.run + 1, ..Default::default() };
            self.lines.clear();
            self.hold = None;
            self.unread = 0;
        }
        let r = self.replay.as_mut()?;
        r.at = t;
        let mut due = vec![];
        while r.next.front().is_some_and(|m| m.0 <= t) {
            due.extend(r.next.pop_front());
        }
        let want = !r.loading && !r.done && r.from < t + 30.0;
        r.loading |= want;
        let ask = want.then(|| (r.vod.clone(), r.from, r.run));
        for (_, m) in due {
            self.add(m, s, now);
        }
        ask
    }

    /// A page of it arrived.
    pub fn replayed(&mut self, run: u64, page: Result<(Vec<Replayed>, bool), String>) {
        let Some(r) = self.replay.as_mut().filter(|r| r.run == run) else { return };
        r.loading = false;
        let Ok((list, more)) = page else {
            r.done = true;
            return;
        };
        let last = list.last().map(|m| m.0);
        let before = r.next.len();
        for m in list {
            if r.seen.insert(m.1.id.clone()) {
                r.next.push_back(m);
            }
        }
        // (pages start at whole seconds: one full of a single second must move on)
        r.from = match last {
            Some(l) if l.floor() > r.from => l.floor(),
            _ => r.from + if r.next.len() > before { 1.0 } else { 5.0 },
        };
        r.done = !more;
    }

    // -------------------------------------------------------------- laying out

    fn badge_list(&self, m: &Msg, g: &Globals, s: &Settings) -> Vec<Arc<Badge>> {
        if !s.badges {
            return vec![];
        }
        let extra = g.badges(&m.user_id, s.bttv_badges, s.ffz_badges);
        let bot = extra.iter().any(|b| b.bot);
        let mut out: Vec<Arc<Badge>> = m
            .badges
            .iter()
            .filter(|b| !(bot && b.0 == "moderator"))
            .filter_map(|b| {
                let (title, url) = self.badges.get(b)?.clone();
                // the channel's own (FrankerFaceZ)
                let own = match b.0.as_str() {
                    "moderator" if s.ffz_badges => self.channel.mod_badge.clone(),
                    "vip" if s.ffz_badges => self.channel.vip_badge.clone(),
                    _ => None,
                };
                let color = (b.0 == "moderator" && own.is_some()).then_some([0x34, 0xae, 0x0a]);
                Some(Arc::new(Badge { title, url: own.unwrap_or(url), color, bot: false }))
            })
            .collect();
        out.extend(extra);
        out
    }

    /// Where everything in a message goes: its height, the pieces, and whether an emote's
    /// size was only guessed.
    fn lay(&self, p: &Painter, m: &Msg, deleted: bool, width: f32, c: &Look) -> (f32, Vec<Run>, bool) {
        let s = c.s;
        let size = s.chat_font;
        let (plain, strong, small) = (font(size), bold(size), font(size - 2.0));
        let measure = |t: &str, f: &FontId| p.layout_no_wrap(t.to_string(), f.clone(), Color32::WHITE).size();
        let row_h = (size * 1.5).round();
        let space = measure(" ", &plain).x;
        let mut guessed = false;
        let mut f = Flow { measure: &measure, width, x: 0.0, y: 0.0, row_h, head: vec![], row: vec![], rows: vec![], said: String::new(), rtl: false, runs: vec![] };
        let notice = m.login.is_empty();
        let text = if deleted || notice { c.p.dim } else { c.p.text };

        // "Bob subscribed", or who this answers, above the message
        if !m.system.is_empty() {
            // (a Hebrew name doesn't turn Twitch's sentence around)
            f.rtl = bidi::starts_rtl(m.system.strip_prefix(m.name.as_str()).unwrap_or(&m.system));
            for w in m.system.split(' ').filter(|w| !w.is_empty()) {
                let z = measure(w, &strong);
                f.push(z.x, z.y, What::Text(w.to_string(), c.p.text, strong.clone()), w, space);
            }
            f.end();
            if m.text.is_empty() {
                return (f.y, join(f.runs, space), false);
            }
        } else if let Some(r) = &m.reply {
            let h = measure("A", &small).y;
            f.runs.push(Run { r: Rect::from_min_size(pos2(0.0, 0.0), vec2(width, h)), what: What::Reply(format!("↪ {}: {}", bidi::isolate(&r.name), r.text)) });
            f.y = h + 1.0;
        }

        // time, badges, name
        if s.timestamps && m.ts > 0 {
            let t = chrono::DateTime::from_timestamp_millis(m.ts).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
            let z = measure(&t, &small);
            f.push_head(z.x, z.y, What::Text(t, c.p.dim, small.clone()), 0.0);
        }
        for b in self.badge_list(m, c.g, s) {
            let side = (size * 1.32).round();
            f.push_head(side, side, What::Badge(b), 4.0);
        }
        if m.bits > 0 {
            let t = format!("{} bits", m.bits);
            let z = measure(&t, &strong);
            f.push_head(z.x, z.y, What::Text(t, c.p.accent, strong.clone()), 5.0);
        }
        let name_c = if notice { text } else { name_color(m, c.p, s.readable_names) };
        if !notice {
            // (a name in other letters shows the login too, like on Twitch)
            let mut n = if m.name.is_empty() { m.login.clone() } else { m.name.clone() };
            if !n.eq_ignore_ascii_case(&m.login) {
                n = format!("{} ({})", bidi::isolate(&n), m.login);
            }
            if !m.action {
                n.push(':');
            }
            let z = measure(&n, &strong);
            f.push_head(z.x.min(width), z.y, What::Name(n, name_c), 5.0);
        }

        f.rtl = bidi::starts_rtl(&m.text);
        let ink = if m.action && !deleted { name_c } else { text };
        let toks = if deleted && s.deleted == Deleted::Strike { vec![Tok::Word("<message deleted>".into())] } else { tokens(m, &self.index, s.bttv_modifiers, s.ffz_effects) };
        for t in toks {
            match t {
                Tok::Emote(layers) => {
                    let h = s.emote_size;
                    let z = match c.sprites.size(&layers[0].url, (h * c.ppp).round() as u32) {
                        Some(z) => z / c.ppp,
                        None => {
                            guessed = true;
                            vec2(h, h)
                        }
                    };
                    let e = layers[0].effect;
                    let z = if e & fx::WIDE != 0 { vec2(z.x * 2.0, z.y) } else if e & (fx::LEFT | fx::RIGHT) != 0 { vec2(z.y, z.x.min(z.y * 1.5)) } else { z };
                    let gap = if e & fx::TIGHT != 0 { 0.0 } else { space };
                    f.push(z.x.min(width), z.y, What::Emote(layers), SIGN, gap);
                }
                Tok::Link(w, u) => {
                    for (k, part) in fit(&w, width, |t| measure(t, &plain).x).into_iter().enumerate() {
                        let z = measure(&part, &plain);
                        f.push(z.x, z.y, What::Link(part, u.clone()), WORD, if k == 0 { space } else { 0.0 });
                    }
                }
                Tok::Mention(w) => {
                    let z = measure(&w, &strong);
                    f.push(z.x, z.y, What::Text(w, ink, strong.clone()), WORD, space);
                }
                Tok::Word(w) => {
                    for (k, part) in fit(&w, width, |t| measure(t, &plain).x).into_iter().enumerate() {
                        let z = measure(&part, &plain);
                        f.push(z.x, z.y, What::Text(part.clone(), ink, plain.clone()), &part, if k == 0 { space } else { 0.0 });
                    }
                }
            }
        }
        f.end();
        (f.y.max(row_h), join(f.runs, space), guessed)
    }

    fn line_height(&mut self, i: usize, p: &Painter, width: f32, c: &Look) -> f32 {
        let l = &self.lines[i];
        let stale = l.laid.h == 0.0 || l.laid.width != width || l.laid.generation != self.generation || l.laid.guessed.is_some_and(|g| g != c.sprites.sized);
        if stale {
            let (h, runs, guessed) = self.lay(p, &l.msg, l.deleted, width, c);
            let generation = self.generation;
            self.lines[i].laid = Laid { width, generation, guessed: guessed.then_some(c.sprites.sized), h, runs };
        }
        self.lines[i].laid.h + PAD * 2.0
    }
}

const PAD: f32 = 3.5;
/// Left and right of the messages.
const SIDE: f32 = 10.0;

/// What drawing needs to know.
pub struct Look<'a> {
    pub s: &'a Settings,
    pub p: &'a Pal,
    pub g: &'a Globals,
    pub sprites: &'a Sprites,
    pub ppp: f32,
}

/// Words of one kind next to each other become one piece of text.
fn join(runs: Vec<Run>, space: f32) -> Vec<Run> {
    let mut out: Vec<Run> = vec![];
    for r in runs {
        if let (Some(Run { r: lr, what: What::Text(lt, lc, lf) }), What::Text(t, c, f)) = (out.last_mut(), &r.what) {
            let gap = r.r.left() - lr.right();
            if *lc == *c && *lf == *f && (lr.top() - r.r.top()).abs() < 0.5 && (gap - space).abs() < 0.5 && !bidi::has_rtl(lt) && !bidi::has_rtl(t) {
                lt.push(' ');
                lt.push_str(t);
                lr.max.x = r.r.right();
                continue;
            }
        }
        out.push(r);
    }
    out
}

/// A word in pieces that fit the width.
fn fit(w: &str, width: f32, measure: impl Fn(&str) -> f32) -> Vec<String> {
    if measure(w) <= width {
        return vec![w.to_string()];
    }
    let mut out = vec![];
    let mut cur = String::new();
    for c in w.chars() {
        cur.push(c);
        if cur.len() > 8 && measure(&cur) > width - 4.0 {
            let last = cur.pop();
            out.push(std::mem::take(&mut cur));
            cur.extend(last);
        }
    }
    out.push(cur);
    out
}

pub fn contains_word(text: &str, word: &str) -> bool {
    let word = word.trim().to_lowercase();
    if word.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric() && c != '_');
    text.match_indices(&word).any(|(i, _)| edge(text[..i].chars().next_back()) && edge(text[i + word.len()..].chars().next()))
}

// ------------------------------------------------------------------ drawing

/// What's under the pointer in the list.
#[derive(Default)]
pub struct Hit {
    /// a name: login, name
    pub name: Option<(String, String)>,
    pub link: Option<String>,
    /// the message, and where it is
    pub over: Option<(u64, Rect)>,
    /// what to say about it, and an emote's picture
    pub tip: Option<(String, Option<String>)>,
}

impl Chat {
    /// Which messages are in view and where their tops are, scrolled by `wheel`.
    fn arrange(&mut self, painter: &Painter, r: Rect, wheel: f32, dt: f32, c: &Look) -> Vec<(usize, f32)> {
        let width = (r.width() - SIDE * 2.0).max(60.0);
        let n = self.lines.len();
        let mut shown: Vec<(usize, f32)> = vec![];
        if n == 0 {
            return shown;
        }
        if wheel > 0.0 && self.hold.is_none() {
            // scrolling up: what's at the top now becomes the message held there
            let mut y = r.bottom();
            let mut i = n;
            while i > 0 && y > r.top() {
                i -= 1;
                y -= self.line_height(i, painter, width, c);
            }
            if y < r.top() || i > 0 {
                self.hold = Some((self.lines[i].seq, y - r.top()));
                self.slide = 0.0;
            }
        }
        if let Some((seq, off)) = self.hold {
            let mut i = self.lines.partition_point(|l| l.seq < seq).min(n - 1);
            let mut top = r.top() + if self.lines[i].seq == seq { off } else { 0.0 } + wheel;
            while top > r.top() && i > 0 {
                i -= 1;
                top -= self.line_height(i, painter, width, c);
            }
            if i == 0 {
                top = top.min(r.top());
            }
            let mut h = self.line_height(i, painter, width, c);
            while top + h < r.top() && i + 1 < n {
                top += h;
                i += 1;
                h = self.line_height(i, painter, width, c);
            }
            let first = (self.lines[i].seq, top - r.top());
            let mut y = top;
            while i < n && y < r.bottom() {
                shown.push((i, y));
                y += self.line_height(i, painter, width, c);
                i += 1;
            }
            if i < n || y > r.bottom() + 1.0 {
                self.hold = Some(first);
                return shown;
            }
            // at the end again
            self.hold = None;
            self.unread = 0;
            shown.clear();
        }
        // newest at the bottom, upwards; new ones push the rest up smoothly
        let mut y = r.bottom();
        let mut i = n;
        let mut fresh = 0.0;
        while i > 0 && y > r.top() - self.slide.max(0.0) - fresh {
            i -= 1;
            let new = self.lines[i].laid.h == 0.0;
            let h = self.line_height(i, painter, width, c);
            if new {
                fresh += h;
            }
            y -= h;
            shown.push((i, y));
        }
        // (a busy chat, or a whole screenful at once, just appears)
        let still = !c.s.smooth_chat || self.arrivals.len() > 9 || fresh > r.height() * 0.5;
        self.slide = if still { 0.0 } else { self.slide + fresh };
        if self.slide > 0.4 {
            self.slide *= (-dt * 13.0).exp();
            painter.ctx().request_repaint();
        } else {
            self.slide = 0.0;
        }
        let by = self.slide;
        // few messages start at the top, not the bottom
        let up = shown.last().filter(|t| t.0 == 0 && t.1 > r.top()).map_or(0.0, |t| t.1 - r.top());
        let by = if up > 0.0 { (by - up).max(-up) } else { by };
        shown.retain_mut(|(_, y)| {
            *y += by;
            *y < r.bottom()
        });
        shown
    }

    /// Draws the messages in `r`. `pointer`: where it is, when nothing is over the list.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_list(&mut self, ui: &egui::Ui, r: Rect, s: &Settings, pal: &Pal, g: &Globals, sprites: &mut Sprites, pointer: Option<egui::Pos2>, wheel: f32) -> Hit {
        let mut hit = Hit::default();
        let painter = ui.painter().with_clip_rect(r);
        let ppp = ui.ctx().pixels_per_point();
        // anything about the look changed: lay out again
        let look = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (s.chat_font.to_bits(), s.emote_size.to_bits(), ppp.to_bits(), pal.dark, s.timestamps, s.badges, s.bttv_badges, s.ffz_badges).hash(&mut h);
            (s.bttv_modifiers, s.ffz_effects, s.readable_names, s.deleted as u8, g.emotes.len(), self.badges.len()).hash(&mut h);
            h.finish()
        };
        if look != self.look {
            self.look = look;
            self.generation += 1;
        }
        let time = ui.input(|i| i.time);
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let shown = self.arrange(&painter, r, wheel, dt, &Look { s, p: pal, g, sprites, ppp });
        for (i, top) in shown {
            let line = &self.lines[i];
            let h = line.laid.h + PAD * 2.0;
            let full = Rect::from_min_size(pos2(r.left(), top), vec2(r.width(), h));
            if full.bottom() < r.top() || full.top() > r.bottom() {
                continue;
            }
            let m = &line.msg;
            let over = pointer.is_some_and(|p| full.contains(p));
            let (back, bar) = if line.marked {
                (theme::hex(0xd0342c).gamma_multiply(0.28), Some(theme::hex(0xff5a4f)))
            } else if !m.system.is_empty() {
                (pal.accent.gamma_multiply(0.16), Some(pal.accent))
            } else if m.first && s.first_messages {
                (theme::hex(0x2fb344).gamma_multiply(0.14), Some(theme::hex(0x2fb344)))
            } else if over {
                (pal.text.gamma_multiply(0.06), None)
            } else if s.split_chat && line.odd {
                (pal.text.gamma_multiply(0.035), None)
            } else {
                (Color32::TRANSPARENT, None)
            };
            if back != Color32::TRANSPARENT {
                painter.rect_filled(full, 0.0, back);
            }
            if let Some(b) = bar {
                painter.rect_filled(Rect::from_min_size(full.min, vec2(3.0, h)), 0.0, b);
            }
            if over {
                hit.over = Some((line.seq, full));
            }
            let dim = if line.deleted { 0.5 } else { 1.0 };
            let at = vec2(r.left() + SIDE, top + PAD);
            for run in &line.laid.runs {
                let rr = run.r.translate(at);
                if rr.bottom() < r.top() || rr.top() > r.bottom() {
                    continue;
                }
                let here = pointer.is_some_and(|p| rr.contains(p));
                let underline = |c: Color32| painter.hline(rr.x_range(), rr.bottom() - 1.0, egui::Stroke::new(1.0, c));
                match &run.what {
                    What::Text(t, col, f) => text_at(&painter, rr.min, t, f.clone(), col.gamma_multiply(dim), f32::INFINITY),
                    What::Reply(t) => text_at(&painter, rr.min, t, font(s.chat_font - 2.0), pal.dim, rr.width()),
                    What::Name(t, col) => {
                        text_at(&painter, rr.min, t, bold(s.chat_font), *col, f32::INFINITY);
                        if here {
                            underline(*col);
                            hit.name = Some((m.login.clone(), m.name.clone()));
                        }
                    }
                    What::Link(t, u) => {
                        text_at(&painter, rr.min, t, font(s.chat_font), pal.link.gamma_multiply(dim), f32::INFINITY);
                        if here {
                            underline(pal.link);
                            hit.link = Some(u.clone());
                            hit.tip = Some((u.clone(), None));
                        }
                    }
                    What::Badge(b) => {
                        draw_badge(&painter, rr, b, sprites, ppp, pal);
                        if here {
                            hit.tip = Some((b.title.clone(), None));
                        }
                    }
                    What::Emote(layers) => {
                        let moving = match s.animate {
                            Animate::Always => true,
                            Animate::Hover => over,
                            Animate::Never => false,
                        };
                        draw_emote(&painter, rr, layers, sprites, ppp, moving, time, dim);
                        if here {
                            let mut t = layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(" + ");
                            t.push_str(&format!("\n{}", layers[0].from.name()));
                            if !layers[0].by.is_empty() {
                                t.push_str(&format!(", by {}", layers[0].by));
                            }
                            hit.tip = Some((t, Some(layers[0].url.clone())));
                        }
                    }
                }
            }
            if line.deleted && over && hit.tip.is_none() {
                hit.tip = Some(("Deleted by a moderator".into(), None));
            }
        }
        hit
    }
}

fn text_at(p: &Painter, at: egui::Pos2, t: &str, f: FontId, c: Color32, max_w: f32) {
    if bidi::has_rtl(t) || max_w.is_finite() {
        let g = bidi::galley(p, t, f, c, max_w.min(4000.0), 1);
        let x = bidi::draw_x(&g, at.x, at.x + g.size().x);
        p.galley(pos2(x, at.y), g, c);
    } else {
        let g = p.layout_no_wrap(t.to_string(), f, c);
        p.galley(at, g, c);
    }
}

fn draw_badge(p: &Painter, r: Rect, b: &Badge, sprites: &mut Sprites, ppp: f32, pal: &Pal) {
    if let Some([x, y, z]) = b.color {
        p.rect_filled(r, 3.0, Color32::from_rgb(x, y, z));
    }
    if b.url.is_empty() {
        // BetterTTV's
        p.rect_filled(r, 3.0, theme::hex(0xd50014));
        p.text(r.center(), egui::Align2::CENTER_CENTER, "b", bold(r.height() * 0.72), Color32::WHITE);
        return;
    }
    match sprites.get(&b.url, (r.height() * ppp).round() as u32, Filter::None, false) {
        Some(pic) => {
            let at = on_pixels(Rect::from_center_size(r.center(), pic.size / ppp), ppp);
            p.image(pic.tex, at, pic.uv, Color32::WHITE);
        }
        None if b.color.is_none() => {
            p.rect_filled(r, 3.0, pal.surface);
        }
        None => {}
    }
}

/// Moved onto whole pixels, so pictures stay sharp.
fn on_pixels(r: Rect, ppp: f32) -> Rect {
    r.translate(vec2((r.left() * ppp).round() / ppp - r.left(), (r.top() * ppp).round() / ppp - r.top()))
}

/// Draws an emote with its overlays and effects.
#[allow(clippy::too_many_arguments)]
pub fn draw_emote(p: &Painter, r: Rect, layers: &[Layer], sprites: &mut Sprites, ppp: f32, moving: bool, time: f64, dim: f32) {
    let h = r.height();
    for (i, l) in layers.iter().enumerate() {
        // (overlays take the base's effects along)
        let e = layers[0].effect | l.effect;
        let turned = e & (fx::LEFT | fx::RIGHT) != 0 && i == 0;
        let px = ((if turned { r.width() } else { h }) * ppp).round() as u32;
        let filter = if e & fx::CURSED != 0 { Filter::Cursed } else if e & fx::RED != 0 { Filter::Red } else { Filter::None };
        let Some(pic) = sprites.get(&l.url, px, filter, moving) else { continue };
        let mut size = pic.size / ppp;
        if e & fx::WIDE != 0 && i == 0 {
            size.x *= 2.0;
        }
        let mut tint = Color32::WHITE;
        let mut center = r.center();
        let mut uv = pic.uv;
        let mut angle = 0.0f32;
        let mut alpha = dim;
        let t = if moving { time } else { 0.0 };
        if e & fx::MOVING != 0 && moving {
            p.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        if e & fx::FLIP_X != 0 {
            (uv.min.x, uv.max.x) = (uv.max.x, uv.min.x);
        }
        if e & fx::FLIP_Y != 0 {
            (uv.min.y, uv.max.y) = (uv.max.y, uv.min.y);
        }
        if e & fx::LEFT != 0 {
            angle -= std::f32::consts::FRAC_PI_2;
        }
        if e & fx::RIGHT != 0 {
            angle += std::f32::consts::FRAC_PI_2;
        }
        if e & fx::SPIN != 0 {
            angle += (t * 4.2 % std::f64::consts::TAU) as f32;
        }
        if e & fx::RAINBOW != 0 {
            tint = egui::ecolor::Hsva::new((t * 0.5).fract() as f32, 0.55, 1.0, 1.0).into();
        }
        if e & (fx::SHAKE | fx::RED) != 0 && moving {
            center += vec2((t * 61.0).sin() as f32, (t * 73.0).cos() as f32) * h * 0.05;
        }
        if e & fx::JAM != 0 {
            let a = (t * 9.5) as f32;
            center += vec2(a.cos() * h * 0.07, a.sin().abs() * -h * 0.06);
            angle += a.cos() * 0.12;
        }
        if e & fx::BOUNCE != 0 {
            let k = ((t * 6.3).sin().abs()) as f32;
            size.y *= 0.82 + 0.18 * k;
            center.y = r.bottom() - size.y / 2.0 - h * 0.1 * k;
        }
        if e & (fx::ARRIVE | fx::LEAVE) != 0 && moving {
            let c = ((t * 0.6).fract() as f32 * 1.3).min(1.0);
            let k = if e & fx::ARRIVE != 0 { 1.0 - (1.0 - c).powi(3) } else { 1.0 - c.powi(3) };
            size *= k.max(0.05);
            angle += (1.0 - k) * 6.0;
            alpha *= k;
        }
        let tint = tint.gamma_multiply(alpha);
        if e & fx::SLIDE != 0 {
            // it runs through its own place, coming back in on the other side
            let k = (t * 0.9).fract() as f32;
            let clip = p.with_clip_rect(p.clip_rect().intersect(r));
            for o in [k, k - 1.0] {
                quad(&clip, Rect::from_center_size(r.center() + vec2(o * r.width(), 0.0), size), angle, pic.tex, uv, tint);
            }
            continue;
        }
        let at = Rect::from_center_size(center, size);
        quad(p, if angle == 0.0 { on_pixels(at, ppp) } else { at }, angle, pic.tex, uv, tint);
    }
}

fn quad(p: &Painter, r: Rect, angle: f32, tex: egui::TextureId, uv: Rect, tint: Color32) {
    let mut mesh = egui::Mesh::with_texture(tex);
    mesh.add_rect_with_uv(r, uv, tint);
    if angle != 0.0 {
        mesh.rotate(egui::emath::Rot2::from_angle(angle), r.center());
    }
    p.add(egui::Shape::mesh(mesh));
}

// ------------------------------------------------------------------ writing

impl Chat {
    /// The word being typed at the end of the box: (where it starts, the word).
    pub fn last_word(&self) -> (usize, &str) {
        let i = self.input.rfind(' ').map_or(0, |i| i + 1);
        (i, &self.input[i..])
    }

    /// Who wrote lately, newest first.
    fn names(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let who = self.lines.iter().rev().map(|l| &l.msg).filter(|m| !m.login.is_empty() && seen.insert(m.login.clone()));
        who.map(|m| if m.name.eq_ignore_ascii_case(&m.login) { m.name.clone() } else { m.login.clone() }).collect()
    }

    /// Emotes whose name has `q` in it, the best matches first.
    pub fn find(&self, q: &str, max: usize) -> Vec<Offer> {
        let q = q.to_lowercase();
        let mut out: Vec<(usize, Offer)> = vec![];
        let mut have = HashSet::new();
        let mut add = |name: &str, url: String, from: &'static str| {
            let low = name.to_lowercase();
            if let Some(i) = low.find(&q).filter(|_| have.insert(name.to_string())) {
                let rank = if low == q { 0 } else if i == 0 { 1 } else { 2 };
                out.push((rank * 1000 + name.len(), Offer { name: name.to_string(), url, from }));
            }
        };
        for (id, name) in self.mine.iter().flat_map(|g| &g.1) {
            add(name, emotes::twitch_url(id), "Twitch");
        }
        for e in self.index.all() {
            add(&e.name, e.url.clone(), e.from.name());
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
        out.into_iter().map(|o| o.1).take(max).collect()
    }

    /// What Tab can turn a word into: emotes, then people.
    pub fn completions(&self, word: &str) -> Vec<String> {
        let low = word.trim_start_matches([':', '@']).to_lowercase();
        if word.is_empty() {
            return vec![];
        }
        let people = self.names().into_iter().filter(|x| x.to_lowercase().starts_with(&low));
        if word.starts_with('@') {
            return people.map(|x| format!("@{x}")).take(30).collect();
        }
        let mut v: Vec<String> = self.find(&low, 400).into_iter().map(|o| o.name).filter(|n| n.to_lowercase().starts_with(&low)).take(30).collect();
        if !word.starts_with(':') {
            v.extend(people.take(10));
        }
        v
    }

    /// The emote list's groups (made when it's first opened).
    pub fn groups(&mut self) -> Arc<Offers> {
        if self.offers.is_empty() {
            let mut out: Offers = vec![];
            for e in self.index.all() {
                let title = if e.channel { format!("This channel, {}", e.from.name()) } else { e.from.name().to_string() };
                let o = Offer { name: e.name.clone(), url: e.url.clone(), from: e.from.name() };
                match out.iter_mut().find(|g| g.0 == title) {
                    Some(g) => g.1.push(o),
                    None => out.push((title, vec![o])),
                }
            }
            for (who, list) in &self.mine {
                out.push((who.clone(), list.iter().map(|(id, name)| Offer { name: name.clone(), url: emotes::twitch_url(id), from: "Twitch" }).collect()));
            }
            self.offers = Arc::new(out);
        }
        self.offers.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index() -> Index {
        let e = |name: &str, overlay, effect| Emote { name: name.into(), url: name.into(), from: From::Ffz, channel: false, overlay, effect, by: String::new() };
        Index::build(&Globals::default(), &emotes::Channel { emotes: vec![e("Pog", false, 0), e("Hat", true, 0), e("ffzX", false, fx::FLIP_X)], ..Default::default() }, |_| true)
    }

    fn toks(t: &str, emotes: Vec<(usize, usize, String)>) -> Vec<Tok> {
        tokens(&Msg { text: t.into(), emotes, ..Default::default() }, &index(), true, true)
    }

    fn effect(t: &Tok) -> (usize, u32) {
        match t {
            Tok::Emote(l) => (l.len(), l[0].effect),
            t => panic!("{t:?}"),
        }
    }

    #[test]
    fn emotes_and_what_goes_on_them() {
        let t = toks("hi Pog ffzX Hat there", vec![]);
        assert_eq!(t.len(), 3);
        assert_eq!(effect(&t[1]), (2, fx::FLIP_X));
        // BetterTTV's go before
        let t = toks("w! h! Pog", vec![]);
        assert_eq!((t.len(), effect(&t[0])), (1, (1, fx::WIDE | fx::FLIP_X)));
        // without an emote they're words
        assert_eq!(toks("w! hello", vec![]), [Tok::Word("w!".into()), Tok::Word("hello".into())]);
        // what can't be seen isn't a word
        assert_eq!(toks("hi \u{e0000}", vec![]).len(), 1);
        // Twitch's, by character (not byte) position
        let t = toks("שלום Kappa !", vec![(5, 10, "25".into())]);
        assert_eq!(t.len(), 3);
        assert_eq!(effect(&t[1]).0, 1);
    }

    #[test]
    fn links_and_mentions() {
        assert_eq!(link("https://a.b/c?d=e,"), Some("https://a.b/c?d=e".into()));
        assert_eq!(link("youtu.be/abc"), Some("https://youtu.be/abc".into()));
        assert_eq!(link("wait.what"), None);
        assert_eq!(link("3.5"), None);
        assert!(matches!(&toks("@Some_One, hi", vec![])[0], Tok::Mention(_)));
    }

    #[test]
    fn whole_words() {
        assert!(contains_word("hey Bob!", "bob"));
        assert!(!contains_word("bobby", "bob"));
        assert!(contains_word("אז דני אמר", "דני"));
        assert!(!contains_word("x", " "));
    }

    #[test]
    fn right_to_left_rows() {
        // (letters as wide as 10, spaces too)
        let measure = |t: &str, _: &FontId| vec2(t.chars().count() as f32 * 10.0, 10.0);
        let f = font(10.0);
        let seen = |said: &str, width: f32, name: Option<&str>| {
            let mut fl = Flow { measure: &measure, width, x: 0.0, y: 0.0, row_h: 10.0, head: vec![], row: vec![], rows: vec![], said: String::new(), rtl: bidi::starts_rtl(said), runs: vec![] };
            if let Some(n) = name {
                fl.push_head(measure(n, &f).x, 10.0, What::Name(n.into(), Color32::WHITE), 0.0);
            }
            for w in said.split(' ') {
                let z = measure(w, &f);
                match w.strip_prefix('*') {
                    Some(_) => fl.push(z.x, z.y, What::Emote(vec![]), SIGN, 10.0),
                    None if w.starts_with('@') => fl.push(z.x, z.y, What::Text(w.into(), Color32::WHITE, f.clone()), WORD, 10.0),
                    None => fl.push(z.x, z.y, What::Text(w.into(), Color32::WHITE, f.clone()), w, 10.0),
                }
            }
            fl.end();
            // as it's read from left to right, letter by letter
            let mut rows: Vec<String> = vec![];
            let mut last = (-1.0, 0.0);
            for r in &fl.runs {
                if r.r.top() != last.0 {
                    rows.push(" ".repeat((r.r.left() / 10.0).round() as usize));
                    last = (r.r.top(), r.r.left());
                }
                let gap = ((r.r.left() - last.1) / 10.0).round();
                assert!(gap >= 0.0, "{:?}", fl.runs);
                let row = rows.last_mut().unwrap();
                row.push_str(&" ".repeat(gap as usize));
                match &r.what {
                    What::Text(t, ..) if bidi::has_rtl(t) => row.push_str(&bidi::reversed(t)),
                    What::Text(t, ..) | What::Name(t, _) => row.push_str(t),
                    _ => row.push_str("**"),
                }
                last.1 = r.r.right();
            }
            rows
        };
        assert_eq!(seen("a b c", 900.0, None), ["a b c"]);
        assert_eq!(seen("אחת שתיים two words", 190.0, None), ["two words םייתש תחא"]);
        assert_eq!(seen("hi אחת שתיים ok", 900.0, None), ["hi םייתש תחא ok"]);
        // signs beside words
        assert_eq!(seen("LOL זה טוב!!!", 900.0, None), ["LOL בוט הז!!!"]);
        assert_eq!(seen("זה LOL!!! (טוב)", 150.0, None), ["(בוט) !!!LOL הז"]);
        // a number goes with the English word before it
        assert_eq!(seen("יש Windows 11 חדש", 170.0, None), ["שדח Windows 11 שי"]);
        assert_eq!(seen("עוד 5 10 דקות", 130.0, None), ["תוקד 10 5 דוע"]);
        // emotes, mentions, the name in front, and rows
        assert_eq!(seen("שלום @dan *K מה", 150.0, None), ["המ ** @dan םולש"]);
        assert_eq!(seen("שלום לכם", 200.0, Some("dan:")), ["dan:        םכל םולש"]);
        assert_eq!(seen("אחת שתיים שלוש", 90.0, None), ["םייתש תחא", "     שולש"]);
        assert_eq!(seen("ab cd ef", 50.0, None), ["ab cd", "ef"]);
    }

    #[test]
    fn names_can_be_read() {
        let bg = theme::hex(0x0e0d12);
        let c = readable(Color32::from_rgb(0, 0, 255), bg);
        assert!(c.r() > 60, "blue on black is lifted: {c:?}");
        assert_eq!(readable(Color32::from_rgb(0, 255, 127), bg), Color32::from_rgb(0, 255, 127));
    }

    #[test]
    fn deleted_messages_stay_dimmed_or_go() {
        let mut s = Settings::default();
        let m = |id: &str, login: &str| Event::Message(Box::new(Msg { id: id.into(), login: login.into(), text: "x".into(), ..Default::default() }));
        let mut c = Chat::default();
        c.event(m("1", "bob"), &s, 0.0);
        c.event(m("2", "amy"), &s, 0.0);
        c.event(Event::ClearUser("bob".into(), 60), &s, 0.0);
        assert_eq!(c.lines.iter().map(|l| l.deleted).collect::<Vec<_>>(), [true, false]);
        s.deleted = Deleted::Hide;
        c.event(Event::ClearMessage("2".into()), &s, 0.0);
        assert_eq!(c.lines.len(), 1);
    }

    #[test]
    fn a_recordings_chat_follows_playback() {
        let s = Settings::default();
        let mut c = Chat::of_video("x", "1", "9", "");
        let m = |t: f64| (t, Msg { id: t.to_string(), login: "a".into(), text: "t".into(), ..Default::default() });
        let (_, from, run) = c.follow(100.0, &s, 0.0).unwrap();
        assert_eq!(from, 85.0);
        assert!(c.follow(100.5, &s, 0.0).is_none(), "one request at a time");
        c.replayed(run, Ok((vec![m(90.0), m(99.0), m(103.5)], true)));
        assert!(c.follow(101.0, &s, 0.0).is_some(), "more is needed soon");
        assert_eq!(c.lines.len(), 2);
        c.replayed(run, Ok((vec![m(103.5), m(104.0)], true)));
        c.follow(104.0, &s, 0.0);
        assert_eq!(c.lines.len(), 4, "the overlap isn't shown twice");
        let (_, from, again) = c.follow(10.0, &s, 0.0).unwrap();
        assert!(c.lines.is_empty() && from == 0.0 && again != run);
    }
}
