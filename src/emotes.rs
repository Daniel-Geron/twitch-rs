//! Emotes and badges from BetterTTV, FrankerFaceZ and (optionally) 7TV, and the effects their
//! modifier words put on emotes.

use crate::tw::get_json;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum From {
    Twitch,
    Bttv,
    Ffz,
    SevenTv,
}

impl From {
    pub fn name(self) -> &'static str {
        match self {
            From::Twitch => "Twitch",
            From::Bttv => "BetterTTV",
            From::Ffz => "FrankerFaceZ",
            From::SevenTv => "7TV",
        }
    }
}

/// Effects, with FrankerFaceZ's numbers.
pub mod fx {
    pub const HIDDEN: u32 = 1;
    pub const FLIP_X: u32 = 2;
    pub const FLIP_Y: u32 = 4;
    pub const WIDE: u32 = 8;
    pub const SLIDE: u32 = 16;
    pub const ARRIVE: u32 = 32;
    pub const LEAVE: u32 = 64;
    pub const SPIN: u32 = 128;
    pub const RAINBOW: u32 = 2048;
    pub const RED: u32 = 4096;
    pub const SHAKE: u32 = 8192;
    pub const CURSED: u32 = 16_384;
    pub const JAM: u32 = 32_768;
    pub const BOUNCE: u32 = 65_536;
    // BetterTTV's that FrankerFaceZ doesn't have
    pub const LEFT: u32 = 1 << 20;
    pub const RIGHT: u32 = 1 << 21;
    /// no space before it
    pub const TIGHT: u32 = 1 << 22;
    /// the ones that keep moving
    pub const MOVING: u32 = SLIDE | ARRIVE | LEAVE | SPIN | RAINBOW | RED | SHAKE | JAM | BOUNCE;
}

#[derive(Clone, Debug, PartialEq)]
pub struct Emote {
    pub name: String,
    pub url: String,
    pub from: From,
    /// the channel's own, not a global one
    pub channel: bool,
    /// drawn over the emote before it
    pub overlay: bool,
    /// a modifier: what it does to the emote before it ([`fx`])
    pub effect: u32,
    pub by: String,
}

pub fn twitch_url(id: &str) -> String {
    format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/2.0")
}

/// BetterTTV's modifier words, which go before an emote.
pub fn bttv_modifier(word: &str) -> Option<u32> {
    Some(match word {
        "w!" => fx::WIDE,
        "h!" => fx::FLIP_X,
        "v!" => fx::FLIP_Y,
        "z!" => fx::TIGHT,
        "c!" => fx::CURSED,
        "l!" => fx::LEFT,
        "r!" => fx::RIGHT,
        "p!" => fx::RAINBOW,
        "s!" => fx::SHAKE,
        _ => return None,
    })
}

const BTTV_OVERLAYS: [&str; 8] = ["SoSnowy", "IceCold", "SantaHat", "TopHat", "ReinDeer", "CandyCane", "cvMask", "cvHazmat"];

fn text(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn bttv_list(v: Option<&Value>, channel: bool) -> Vec<Emote> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| Emote {
            name: text(e, "code"),
            url: format!("https://cdn.betterttv.net/emote/{}/2x", text(e, "id")),
            from: From::Bttv,
            channel,
            overlay: !channel && BTTV_OVERLAYS.contains(&text(e, "code").as_str()),
            effect: 0,
            by: e.pointer("/user/displayName").and_then(Value::as_str).unwrap_or("").to_string(),
        })
        // (its modifiers are listed as emotes too)
        .filter(|e| !e.name.is_empty() && bttv_modifier(&e.name).is_none())
        .collect()
}

fn ffz_emote(e: &Value, channel: bool) -> Option<Emote> {
    let pick = |k: &str| {
        let u = e.get(k)?;
        u.get("2").or_else(|| u.get("1")).and_then(Value::as_str).map(|s| if s.starts_with("//") { format!("https:{s}") } else { s.to_string() })
    };
    let url = pick("animated").or_else(|| pick("urls")).filter(|u| u.starts_with("https://"))?;
    let modifier = e.get("modifier").and_then(Value::as_bool).unwrap_or(false);
    let flags = e.get("modifier_flags").and_then(Value::as_u64).unwrap_or(0) as u32;
    Some(Emote {
        name: text(e, "name"),
        url,
        from: From::Ffz,
        channel,
        overlay: modifier && flags & fx::HIDDEN == 0,
        effect: if modifier { flags & !fx::HIDDEN } else { 0 },
        by: e.pointer("/owner/display_name").and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

fn ffz_set(set: &Value, channel: bool) -> Vec<Emote> {
    set.get("emoticons").and_then(Value::as_array).into_iter().flatten().filter_map(|e| ffz_emote(e, channel)).collect()
}

fn seventv_list(v: Option<&Value>, channel: bool) -> Vec<Emote> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|e| {
            let n = |p: &str| e.pointer(p).and_then(Value::as_u64).unwrap_or(0);
            Emote {
                name: text(e, "name"),
                url: format!("https://cdn.7tv.app/emote/{}/2x.webp", text(e, "id")),
                from: From::SevenTv,
                channel,
                overlay: n("/flags") & 1 != 0 || n("/data/flags") & 256 != 0,
                effect: 0,
                by: e.pointer("/data/owner/display_name").and_then(Value::as_str).unwrap_or("").to_string(),
            }
        })
        .filter(|e| !e.name.is_empty())
        .collect()
}

/// A picture next to some users' names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Badge {
    pub title: String,
    /// empty: one drawn by us (BetterTTV's are SVGs)
    pub url: String,
    pub color: Option<[u8; 3]>,
    /// takes the moderator badge's place
    pub bot: bool,
}

/// What's the same in every channel.
#[derive(Default)]
pub struct Globals {
    pub emotes: Vec<Emote>,
    /// badge, and the sorted ids of the users who have it
    ffz: Vec<(Arc<Badge>, Vec<u32>)>,
    bttv: HashMap<u32, Arc<Badge>>,
}

impl Globals {
    pub fn badges(&self, user_id: &str, bttv: bool, ffz: bool) -> Vec<Arc<Badge>> {
        let Ok(id) = user_id.parse::<u32>() else { return vec![] };
        let mut out = vec![];
        if ffz {
            out.extend(self.ffz.iter().filter(|(_, ids)| ids.binary_search(&id).is_ok()).map(|(b, _)| b.clone()));
        }
        if bttv {
            out.extend(self.bttv.get(&id).cloned());
        }
        out
    }

    pub fn load() -> Globals {
        let mut g = Globals::default();
        let get = |u: &'static str| std::thread::spawn(move || get_json(u).unwrap_or_default());
        let bttv = get("https://api.betterttv.net/3/cached/emotes/global");
        let ffz = get("https://api.frankerfacez.com/v1/set/global");
        let seven = get("https://7tv.io/v3/emote-sets/global");
        let bttv_badges = get("https://api.betterttv.net/3/cached/badges/twitch");
        let ffz_badges = get("https://api.frankerfacez.com/v1/badges/ids");
        let done = |t: std::thread::JoinHandle<Value>| t.join().unwrap_or_default();
        g.emotes.extend(bttv_list(Some(&done(bttv)), false));
        let v = done(ffz);
        for id in v.get("default_sets").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64) {
            if let Some(set) = v.pointer(&format!("/sets/{id}")) {
                g.emotes.extend(ffz_set(set, false));
            }
        }
        g.emotes.extend(seventv_list(done(seven).get("emotes"), false));
        for b in done(bttv_badges).as_array().into_iter().flatten() {
            if let Ok(id) = text(b, "providerId").parse() {
                let title = b.pointer("/badge/description").and_then(Value::as_str).unwrap_or("BetterTTV");
                g.bttv.insert(id, Arc::new(Badge { title: title.to_string(), ..Default::default() }));
            }
        }
        g.ffz = ffz_badge_list(&done(ffz_badges));
        g
    }
}

fn ffz_badge_list(v: &Value) -> Vec<(Arc<Badge>, Vec<u32>)> {
    let mut out = vec![];
    for b in v.get("badges").and_then(Value::as_array).into_iter().flatten() {
        let url = b.pointer("/urls/2").or_else(|| b.pointer("/urls/1")).and_then(Value::as_str).unwrap_or("");
        let url = if url.starts_with("//") { format!("https:{url}") } else { url.to_string() };
        let mut ids: Vec<u32> = v.pointer(&format!("/users/{}", text(b, "id"))).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64).map(|i| i as u32).collect();
        ids.sort_unstable();
        let badge = Badge { title: text(b, "title"), url, color: crate::irc::parse_color(&text(b, "color")), bot: text(b, "replaces") == "moderator" };
        out.push((Arc::new(badge), ids));
    }
    out
}

/// What a channel adds.
#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub emotes: Vec<Emote>,
    /// its own moderator and VIP badges
    pub mod_badge: Option<String>,
    pub vip_badge: Option<String>,
    /// logins of its bots
    pub bots: Vec<String>,
}

impl Channel {
    pub fn load(id: &str) -> Channel {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return Channel::default();
        }
        let get = |u: String| std::thread::spawn(move || get_json(&u).unwrap_or_default());
        let bttv = get(format!("https://api.betterttv.net/3/cached/users/twitch/{id}"));
        let ffz = get(format!("https://api.frankerfacez.com/v1/room/id/{id}"));
        let seven = get(format!("https://7tv.io/v3/users/twitch/{id}"));
        let mut c = Channel::default();
        let v = bttv.join().unwrap_or_default();
        c.emotes.extend(bttv_list(v.get("channelEmotes"), true));
        c.emotes.extend(bttv_list(v.get("sharedEmotes"), true));
        c.bots = v.get("bots").and_then(Value::as_array).into_iter().flatten().filter_map(|b| b.as_str().map(str::to_lowercase)).collect();
        let v = ffz.join().unwrap_or_default();
        for set in v.get("sets").and_then(Value::as_object).into_iter().flat_map(|m| m.values()) {
            c.emotes.extend(ffz_set(set, true));
        }
        let url = |p: &str| v.pointer(p).and_then(Value::as_str).map(|u| if u.starts_with("//") { format!("https:{u}") } else { u.to_string() });
        c.mod_badge = url("/room/mod_urls/2").or_else(|| url("/room/mod_urls/1"));
        c.vip_badge = url("/room/vip_badge/2").or_else(|| url("/room/vip_badge/1"));
        c.emotes.extend(seventv_list(seven.join().unwrap_or_default().pointer("/emote_set/emotes"), true));
        c
    }
}

/// Emotes by name, as the settings want them.
#[derive(Default)]
pub struct Index {
    map: HashMap<String, Arc<Emote>>,
}

impl Index {
    pub fn build(globals: &Globals, channel: &Channel, on: impl Fn(From) -> bool) -> Index {
        let mut map: HashMap<String, Arc<Emote>> = HashMap::new();
        // (the channel's own win over global ones of the same name)
        for e in channel.emotes.iter().chain(&globals.emotes).filter(|e| on(e.from)) {
            map.entry(e.name.clone()).or_insert_with(|| Arc::new(e.clone()));
        }
        Index { map }
    }

    pub fn get(&self, name: &str) -> Option<&Arc<Emote>> {
        self.map.get(name)
    }

    /// All of them: the channel's first, then by service and name.
    pub fn all(&self) -> Vec<Arc<Emote>> {
        let mut v: Vec<_> = self.map.values().cloned().collect();
        v.sort_by(|a, b| (!a.channel, a.from, a.name.to_lowercase(), &a.name).cmp(&(!b.channel, b.from, b.name.to_lowercase(), &b.name)));
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ffz_modifiers_and_overlays() {
        let e = ffz_emote(&json!({"name":"ffzX","urls":{"1":"//cdn/1","2":"https://cdn/2"},"modifier":true,"modifier_flags":3}), false).unwrap();
        assert_eq!((e.effect, e.overlay, e.url.as_str()), (fx::FLIP_X, false, "https://cdn/2"));
        let e = ffz_emote(&json!({"name":"Hat","urls":{"1":"https://cdn/1"},"modifier":true,"modifier_flags":0}), false).unwrap();
        assert!(e.overlay && e.effect == 0);
    }

    #[test]
    fn the_channels_emote_wins() {
        let bttv = |id: &str, ch| bttv_list(Some(&json!([{"code":"Pog","id":id}])), ch);
        let g = Globals { emotes: bttv("global", false), ..Default::default() };
        let c = Channel { emotes: bttv("own", true), ..Default::default() };
        assert!(Index::build(&g, &c, |_| true).get("Pog").unwrap().url.contains("own"));
        assert!(Index::build(&g, &c, |f| f != From::Bttv).get("Pog").is_none());
    }

    #[test]
    fn badges_by_user() {
        let v = json!({"badges":[{"id":2,"title":"Bot","replaces":"moderator","color":"#595959","urls":{"1":"https://x/1"}}],"users":{"2":[30,10,20]}});
        let g = Globals { ffz: ffz_badge_list(&v), ..Default::default() };
        assert!(g.badges("20", true, true)[0].bot);
        assert!(g.badges("20", true, false).is_empty() && g.badges("25", true, true).is_empty());
    }
}
