//! Twitch's own web API (GraphQL, the one twitch.tv uses): live channels, categories, search,
//! channel pages, recordings, clips, chat replay and, signed in, the channels you follow and
//! sending chat messages. Answers are read leniently, so a field Twitch drops doesn't break a
//! page. Lists hold one page of up to 100 entries: Twitch only lets its own site load more.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::OnceLock;
use std::time::Duration;

const GQL: &str = "https://gql.twitch.tv/gql";
/// twitch.tv's own (public) client id
const CLIENT_ID: &str = "kimne78kx3ncx6brgo4mv6wki5h1ko";
pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

pub fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(20)))
            .user_agent(UA)
            .build()
            .into()
    })
}

pub fn get_bytes(url: &str) -> Result<Vec<u8>, String> {
    let mut r = agent().get(url).call().map_err(|e| e.to_string())?;
    if r.status() != 200 {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    r.body_mut().with_config().limit(20 << 20).read_to_vec().map_err(|e| e.to_string())
}

pub fn get_text(url: &str) -> Result<String, String> {
    String::from_utf8(get_bytes(url)?).map_err(|e| e.to_string())
}

pub fn get_json(url: &str) -> Result<Value, String> {
    serde_json::from_slice(&get_bytes(url)?).map_err(|e| e.to_string())
}

/// Percent-encodes a query value.
pub fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// A random id, new every time the app starts. Without one Twitch takes you for a new visitor
/// and sends recommendations in place of the channels you follow.
fn device_id() -> &'static str {
    use std::hash::{BuildHasher, RandomState};
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| format!("{:016x}{:016x}", RandomState::new().hash_one(1), RandomState::new().hash_one(2)))
}

/// Runs a query; `auth`: as you, when signed in. `device`: with the device id, which only the
/// followed channels need: a recording asked for with one comes in pieces, with ads between.
fn gql_with(query: &str, vars: Value, auth: bool, device: bool) -> Result<Value, String> {
    let mut req = agent().post(GQL).header("Client-Id", CLIENT_ID).header("Content-Type", "application/json");
    let token = auth.then(crate::auth::token).flatten();
    if let Some(t) = &token {
        req = req.header("Authorization", format!("OAuth {t}"));
    }
    if device {
        req = req.header("X-Device-Id", device_id());
    }
    let body = json!({ "query": query, "variables": &vars }).to_string();
    let mut r = req.send(body).map_err(|e| format!("Couldn't reach Twitch: {e}"))?;
    let status = r.status().as_u16();
    let text = r.body_mut().with_config().limit(20 << 20).read_to_string().map_err(|e| e.to_string())?;
    if let (401, Some(t)) = (status, &token) {
        // the sign-in has run out: what doesn't need it still works
        crate::auth::expired(t);
        return gql_with(query, vars, false, device);
    }
    if status == 401 {
        return Err("Twitch no longer accepts the sign-in. Sign in again in Settings.".into());
    }
    let v: Value = serde_json::from_str(&text).map_err(|_| format!("Twitch answered with an error (HTTP {status})."))?;
    let err = v.pointer("/errors/0/message").and_then(Value::as_str).unwrap_or("");
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    // a page with one broken part still has the rest
    let empty = data.as_object().is_none_or(|o| o.values().all(Value::is_null));
    if empty && !err.is_empty() {
        return Err(match err {
            "failed integrity check" => "Twitch only allows this on its own site.".into(),
            "unauthenticated" => "Sign in first (Settings → Account).".into(),
            e => format!("Twitch: {e}"),
        });
    }
    Ok(data)
}

fn gql_as(query: &str, vars: Value, auth: bool) -> Result<Value, String> {
    gql_with(query, vars, auth, false)
}

/// For everything public: never as you, since Twitch leaves some of it out (a live stream's
/// recording) for other apps that are signed in.
fn gql(query: &str, vars: Value) -> Result<Value, String> {
    gql_as(query, vars, false)
}

/// For what's yours: the channels you follow, your emotes, chatting, recordings for subscribers.
fn gql_me(query: &str, vars: Value) -> Result<Value, String> {
    gql_as(query, vars, true)
}

// ------------------------------------------------------------------ types

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
    pub login: String,
    pub name: String,
    pub avatar: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stream {
    pub id: String,
    pub user: User,
    pub title: String,
    pub viewers: u64,
    /// unix seconds
    pub started: i64,
    pub thumb: String,
    pub game: String,
    pub game_slug: String,
    pub tags: Vec<String>,
    /// a rerun, not live
    pub rerun: bool,
    /// the recording of this broadcast so far (for rewinding)
    pub vod: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Video {
    pub id: String,
    pub user: User,
    pub title: String,
    pub secs: f64,
    pub views: u64,
    pub created: i64,
    pub thumb: String,
    pub game: String,
    /// still being streamed
    pub recording: bool,
    pub storyboard: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clip {
    pub slug: String,
    pub user: User,
    pub title: String,
    pub secs: f64,
    pub views: u64,
    pub created: i64,
    pub thumb: String,
    pub curator: String,
    pub game: String,
    /// the recording it's from, and where in it
    pub vod: Option<(String, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Category {
    pub name: String,
    pub slug: String,
    pub viewers: u64,
    pub art: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Panel {
    pub title: String,
    pub image: String,
    pub link: String,
    pub text: String,
}

/// A stream on a channel's schedule.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Segment {
    /// unix seconds; `end` 0 when it has none
    pub start: i64,
    pub end: i64,
    pub title: String,
    pub game: String,
    pub game_slug: String,
}

/// A part of a recording (Twitch makes one per category played).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chapter {
    pub start: f64,
    pub secs: f64,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Channel {
    pub user: User,
    pub banner: String,
    pub desc: String,
    pub followers: u64,
    pub partner: bool,
    pub live: Option<Stream>,
    pub last_live: i64,
    pub videos: Vec<Video>,
    pub highlights: Vec<Video>,
    pub uploads: Vec<Video>,
    /// the streams to come, soonest first
    pub schedule: Vec<Segment>,
    pub panels: Vec<Panel>,
    pub socials: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default)]
pub struct Results {
    /// channel, followers, live stream
    pub channels: Vec<(User, u64, Option<Stream>)>,
    pub categories: Vec<Category>,
}

// ------------------------------------------------------------------ reading

const USER: &str = "id login displayName profileImageURL(width:70)";
const STREAM: &str = "id title type viewersCount createdAt previewImageURL(width:440,height:248) freeformTags{name} game{displayName slug} archiveVideo{id}";
const VIDEO: &str = "id title lengthSeconds viewCount createdAt status previewThumbnailURL(width:440,height:248) seekPreviewsURL game{displayName} owner{id login displayName}";
const CLIP: &str = "slug title durationSeconds viewCount createdAt thumbnailURL(width:480,height:272) curator{displayName} game{displayName} broadcaster{id login displayName} video{id} videoOffsetSeconds";
const GAME: &str = "displayName slug viewersCount boxArtURL(width:188,height:250) tags(tagType:CONTENT){localizedName}";

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or("").to_string()
}

fn n(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(Value::as_u64).unwrap_or(0)
}

pub fn time(v: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(v).map(|t| t.timestamp()).unwrap_or(0)
}

fn nodes(v: Option<&Value>) -> Vec<&Value> {
    let Some(a) = v.and_then(|v| v.get("edges")).and_then(Value::as_array) else { return vec![] };
    a.iter().filter_map(|e| e.get("node")).filter(|n| !n.is_null()).collect()
}

fn user(v: &Value) -> User {
    User { id: s(v, "id"), login: s(v, "login"), name: s(v, "displayName"), avatar: s(v, "profileImageURL") }
}

/// `who`: the channel, when the stream itself doesn't name it.
fn stream(v: &Value, who: Option<&User>) -> Option<Stream> {
    if v.is_null() || s(v, "id").is_empty() {
        return None;
    }
    let user = who.cloned().or_else(|| v.get("broadcaster").map(user)).filter(|u| !u.login.is_empty())?;
    let game = v.get("game").cloned().unwrap_or(Value::Null);
    Some(Stream {
        id: s(v, "id"),
        user,
        title: s(v, "title"),
        viewers: n(v, "viewersCount"),
        started: time(&s(v, "createdAt")),
        thumb: s(v, "previewImageURL"),
        game: s(&game, "displayName"),
        game_slug: s(&game, "slug"),
        tags: v.get("freeformTags").and_then(Value::as_array).map(|a| a.iter().map(|t| s(t, "name")).collect()).unwrap_or_default(),
        rerun: s(v, "type") == "rerun",
        vod: v.pointer("/archiveVideo/id").and_then(Value::as_str).map(str::to_string),
    })
}

fn video(v: &Value) -> Video {
    Video {
        id: s(v, "id"),
        user: v.get("owner").map(user).unwrap_or_default(),
        title: s(v, "title"),
        secs: n(v, "lengthSeconds") as f64,
        views: n(v, "viewCount"),
        created: time(&s(v, "createdAt")),
        thumb: s(v, "previewThumbnailURL"),
        game: v.get("game").map(|g| s(g, "displayName")).unwrap_or_default(),
        recording: s(v, "status") == "RECORDING",
        storyboard: s(v, "seekPreviewsURL"),
    }
}

fn clip(v: &Value) -> Clip {
    let vod = v.pointer("/video/id").and_then(Value::as_str).zip(v.get("videoOffsetSeconds").and_then(Value::as_f64));
    Clip {
        slug: s(v, "slug"),
        user: v.get("broadcaster").map(user).unwrap_or_default(),
        title: s(v, "title"),
        secs: v.get("durationSeconds").and_then(Value::as_f64).unwrap_or(0.0),
        views: n(v, "viewCount"),
        created: time(&s(v, "createdAt")),
        thumb: s(v, "thumbnailURL"),
        curator: v.get("curator").map(|c| s(c, "displayName")).unwrap_or_default(),
        game: v.get("game").map(|g| s(g, "displayName")).unwrap_or_default(),
        vod: vod.map(|(id, t)| (id.to_string(), t)),
    }
}

fn category(v: &Value) -> Category {
    Category {
        name: s(v, "displayName"),
        slug: s(v, "slug"),
        viewers: n(v, "viewersCount"),
        art: s(v, "boxArtURL"),
        tags: v.get("tags").and_then(Value::as_array).map(|a| a.iter().map(|t| s(t, "localizedName")).take(2).collect()).unwrap_or_default(),
    }
}

// ------------------------------------------------------------------ pages

/// The most watched live channels and categories. (Twitch gives 30 channels at most, so the
/// biggest categories' top ones are added.)
pub fn browse() -> Result<(Vec<Stream>, Vec<Category>), String> {
    let live = format!("edges{{node{{{STREAM} broadcaster{{{USER}}}}}}}");
    let q = format!(
        "{{streams(first:30,options:{{sort:VIEWER_COUNT}}){{{live}}} games(first:100,options:{{sort:VIEWER_COUNT}}){{edges{{node{{{GAME}}}}}}} \
         top:games(first:8,options:{{sort:VIEWER_COUNT}}){{edges{{node{{streams(first:15,options:{{sort:VIEWER_COUNT}}){{{live}}}}}}}}}}}"
    );
    let d = gql(&q, json!({}))?;
    let mut all = nodes(d.get("streams"));
    all.extend(nodes(d.get("top")).into_iter().flat_map(|g| nodes(g.get("streams"))));
    let mut seen = std::collections::HashSet::new();
    let mut streams: Vec<Stream> = all.into_iter().filter_map(|v| stream(v, None)).filter(|s| seen.insert(s.user.login.clone())).collect();
    streams.sort_by_key(|s| std::cmp::Reverse(s.viewers));
    Ok((streams, nodes(d.get("games")).into_iter().map(category).collect()))
}

#[derive(Clone, Debug, Default)]
pub struct CategoryPage {
    pub info: Category,
    pub followers: u64,
    pub streams: Vec<Stream>,
    pub clips: Vec<Clip>,
    /// the most watched this week
    pub videos: Vec<Video>,
}

/// Stream languages to pick from: Twitch's code and the name.
pub const LANGUAGES: [(&str, &str); 14] = [
    ("", "Any language"),
    ("EN", "English"),
    ("ES", "Spanish"),
    ("DE", "German"),
    ("FR", "French"),
    ("PT", "Portuguese"),
    ("IT", "Italian"),
    ("RU", "Russian"),
    ("JA", "Japanese"),
    ("KO", "Korean"),
    ("ZH", "Chinese"),
    ("AR", "Arabic"),
    ("HE", "Hebrew"),
    ("TR", "Turkish"),
];

/// Options for lists of streams: `fewest` viewers first, and in this `lang` (empty: any).
/// `quoted`: a category's streams take the language as a string, the top list as a name.
fn stream_options(fewest: bool, lang: &str, quoted: bool) -> String {
    let sort = if fewest { "VIEWER_COUNT_ASC" } else { "VIEWER_COUNT" };
    // (only the codes listed: anything else from the settings file means any)
    let lang = LANGUAGES.iter().find(|l| l.0 == lang).map_or("", |l| l.0);
    match (lang.is_empty(), quoted) {
        (true, _) => format!("sort:{sort}"),
        (false, true) => format!("sort:{sort},languages:[\"{lang}\"]"),
        (false, false) => format!("sort:{sort},languages:[{lang}]"),
    }
}

pub fn category_page(slug: &str, fewest: bool, lang: &str) -> Result<CategoryPage, String> {
    let opts = stream_options(fewest, lang, true);
    let q = format!(
        "query($s:String!){{game(slug:$s){{{GAME} followersCount streams(first:100,options:{{{opts}}}){{edges{{node{{{STREAM} broadcaster{{{USER}}}}}}}}} clips(first:50,criteria:{{period:LAST_WEEK}}){{edges{{node{{{CLIP}}}}}}} \
         videos(first:40,sort:VIEWS){{edges{{node{{{VIDEO}}}}}}}}}}}"
    );
    let d = gql(&q, json!({ "s": slug }))?;
    let g = d.get("game").filter(|g| !g.is_null()).ok_or("There's no such category.")?;
    Ok(CategoryPage {
        info: category(g),
        followers: n(g, "followersCount"),
        streams: nodes(g.get("streams")).into_iter().filter_map(|v| stream(v, None)).collect(),
        clips: nodes(g.get("clips")).into_iter().map(clip).collect(),
        videos: nodes(g.get("videos")).into_iter().map(video).collect(),
    })
}

/// Live streams with this tag, the most watched first (Twitch gives 30 at most).
pub fn tag_streams(tag: &str, lang: &str) -> Result<Vec<Stream>, String> {
    let opts = stream_options(false, lang, false);
    let q = format!("query($t:[String!]){{streams(first:30,options:{{{opts},freeformTags:$t}}){{edges{{node{{{STREAM} broadcaster{{{USER}}}}}}}}}}}");
    let d = gql(&q, json!({ "t": [tag] }))?;
    Ok(nodes(d.get("streams")).into_iter().filter_map(|v| stream(v, None)).collect())
}

/// A channel's most watched videos of all kinds.
pub fn popular_videos(login: &str) -> Result<Vec<Video>, String> {
    let d = gql(&format!("query($l:String!){{user(login:$l){{videos(first:60,sort:VIEWS){{edges{{node{{{VIDEO}}}}}}}}}}}"), json!({ "l": login }))?;
    Ok(nodes(d.pointer("/user/videos")).into_iter().map(video).collect())
}

/// The parts of a recording, by the category played.
pub fn chapters(id: &str) -> Result<Vec<Chapter>, String> {
    let q = "query($i:ID!){video(id:$i){moments(momentRequestType:VIDEO_CHAPTER_MARKERS){edges{node{description positionMilliseconds durationMilliseconds details{... on GameChangeMomentDetails{game{displayName}}}}}}}}";
    let d = gql(q, json!({ "i": id }))?;
    let mut list: Vec<Chapter> = nodes(d.pointer("/video/moments"))
        .into_iter()
        .map(|m| {
            let game = m.pointer("/details/game/displayName").and_then(Value::as_str).unwrap_or("");
            Chapter {
                start: n(m, "positionMilliseconds") as f64 / 1000.0,
                secs: n(m, "durationMilliseconds") as f64 / 1000.0,
                name: if game.is_empty() { s(m, "description") } else { game.to_string() },
            }
        })
        .collect();
    list.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(list)
}

/// The schedule's streams still to come (or going on), soonest first.
fn schedule(v: Option<&Value>, now: i64) -> Vec<Segment> {
    let mut out: Vec<Segment> = v
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|g| !g.get("isCancelled").and_then(Value::as_bool).unwrap_or(false))
        .map(|g| {
            let cat = g.pointer("/categories/0").cloned().unwrap_or(Value::Null);
            Segment { start: time(&s(g, "startAt")), end: time(&s(g, "endAt")), title: s(g, "title"), game: s(&cat, "displayName"), game_slug: s(&cat, "slug") }
        })
        .filter(|g| g.start > 0 && (if g.end > 0 { g.end } else { g.start + 4 * 3600 }) > now)
        .collect();
    out.sort_by_key(|g| g.start);
    out.truncate(14);
    out
}

pub fn channel(login: &str) -> Result<Channel, String> {
    let q = format!(
        "query($l:String!){{user(login:$l){{id login displayName description profileImageURL(width:150) bannerImageURL followers{{totalCount}} roles{{isPartner}} lastBroadcast{{startedAt}} stream{{{STREAM}}} \
         channel{{socialMedias{{title url}} schedule{{segments{{startAt endAt title isCancelled categories{{displayName slug}}}}}}}} panels{{id ... on DefaultPanel{{title imageURL linkURL description}}}} \
         archives:videos(first:60,sort:TIME,type:ARCHIVE){{edges{{node{{{VIDEO}}}}}}} highlights:videos(first:40,sort:TIME,type:HIGHLIGHT){{edges{{node{{{VIDEO}}}}}}} \
         uploads:videos(first:40,sort:TIME,type:UPLOAD){{edges{{node{{{VIDEO}}}}}}}}}}}"
    );
    let d = gql(&q, json!({ "l": login }))?;
    let u = d.get("user").filter(|u| !u.is_null()).ok_or("There's no such channel (or it's banned).")?;
    let me = user(u);
    let list = |v: Option<&Value>| v.and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(Channel {
        banner: s(u, "bannerImageURL"),
        desc: s(u, "description"),
        followers: u.pointer("/followers/totalCount").and_then(Value::as_u64).unwrap_or(0),
        partner: u.pointer("/roles/isPartner").and_then(Value::as_bool).unwrap_or(false),
        live: u.get("stream").and_then(|v| stream(v, Some(&me))),
        last_live: u.pointer("/lastBroadcast/startedAt").and_then(Value::as_str).map(time).unwrap_or(0),
        videos: nodes(u.get("archives")).into_iter().map(video).collect(),
        highlights: nodes(u.get("highlights")).into_iter().map(video).collect(),
        uploads: nodes(u.get("uploads")).into_iter().map(video).collect(),
        schedule: schedule(u.pointer("/channel/schedule/segments"), chrono::Utc::now().timestamp()),
        panels: list(u.get("panels"))
            .iter()
            .map(|p| Panel { title: s(p, "title"), image: s(p, "imageURL"), link: s(p, "linkURL"), text: s(p, "description") })
            .filter(|p| !(p.title.is_empty() && p.image.is_empty() && p.text.is_empty()))
            .collect(),
        socials: list(u.pointer("/channel/socialMedias")).iter().map(|m| (s(m, "title"), s(m, "url"))).collect(),
        user: me,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Period {
    Day,
    #[default]
    Week,
    Month,
    All,
}

impl Period {
    pub const ALL: [(Period, &'static str); 4] = [(Period::Day, "24 hours"), (Period::Week, "7 days"), (Period::Month, "30 days"), (Period::All, "All time")];
}

impl Period {
    fn name(self) -> &'static str {
        match self {
            Period::Day => "LAST_DAY",
            Period::Week => "LAST_WEEK",
            Period::Month => "LAST_MONTH",
            Period::All => "ALL_TIME",
        }
    }
}

/// A category's most watched clips in that time.
pub fn category_clips(slug: &str, p: Period) -> Result<Vec<Clip>, String> {
    let d = gql(&format!("query($s:String!){{game(slug:$s){{clips(first:100,criteria:{{period:{},sort:VIEWS_DESC}}){{edges{{node{{{CLIP}}}}}}}}}}}", p.name()), json!({ "s": slug }))?;
    Ok(nodes(d.pointer("/game/clips")).into_iter().map(clip).collect())
}

pub fn clips(login: &str, p: Period) -> Result<Vec<Clip>, String> {
    let period = p.name();
    let d = gql(&format!("query($l:String!){{user(login:$l){{clips(first:100,criteria:{{period:{period},sort:VIEWS_DESC}}){{edges{{node{{{CLIP}}}}}}}}}}}"), json!({ "l": login }))?;
    Ok(nodes(d.pointer("/user/clips")).into_iter().map(clip).collect())
}

pub fn search(q: &str) -> Result<Results, String> {
    let gq = format!("query($q:String!){{searchUsers(userQuery:$q,first:25){{edges{{node{{{USER} followers{{totalCount}} stream{{{STREAM}}}}}}}}} searchCategories(query:$q,first:12){{edges{{node{{{GAME}}}}}}}}}");
    let d = gql(&gq, json!({ "q": q }))?;
    let channels = nodes(d.get("searchUsers"))
        .into_iter()
        .map(|v| {
            let u = user(v);
            let st = v.get("stream").and_then(|s| stream(s, Some(&u)));
            (u, v.pointer("/followers/totalCount").and_then(Value::as_u64).unwrap_or(0), st)
        })
        .collect();
    Ok(Results { channels, categories: nodes(d.get("searchCategories")).into_iter().map(category).collect() })
}

/// These channels, with their stream when live (in no particular order).
pub fn users(logins: &[String]) -> Result<Vec<(User, Option<Stream>)>, String> {
    let mut out = vec![];
    for part in logins.chunks(80) {
        let d = gql(&format!("query($l:[String!]){{users(logins:$l){{{USER} stream{{{STREAM}}}}}}}"), json!({ "l": part }))?;
        for v in d.get("users").and_then(Value::as_array).into_iter().flatten().filter(|v| !v.is_null()) {
            let u = user(v);
            let st = v.get("stream").and_then(|s| stream(s, Some(&u)));
            out.push((u, st));
        }
    }
    Ok(out)
}

/// Someone in chat, for their card: who, when they joined Twitch (unix seconds), followers.
pub fn person(login: &str) -> Result<(User, i64, u64), String> {
    let d = gql(&format!("query($l:String!){{user(login:$l){{{USER} createdAt followers{{totalCount}}}}}}"), json!({ "l": login }))?;
    let u = d.get("user").filter(|u| !u.is_null()).ok_or("There's no such account.")?;
    Ok((user(u), time(&s(u, "createdAt")), u.pointer("/followers/totalCount").and_then(Value::as_u64).unwrap_or(0)))
}

pub fn video_info(id: &str) -> Result<Video, String> {
    let d = gql(&format!("query($i:ID!){{video(id:$i){{{VIDEO}}}}}"), json!({ "i": id }))?;
    d.get("video").filter(|v| !v.is_null()).map(video).ok_or_else(|| "This video is gone.".into())
}

pub fn clip_info(slug: &str) -> Result<Clip, String> {
    let d = gql(&format!("query($s:ID!){{clip(slug:$s){{{CLIP}}}}}"), json!({ "s": slug }))?;
    d.get("clip").filter(|v| !v.is_null()).map(clip).ok_or_else(|| "This clip is gone.".into())
}

// ------------------------------------------------------------------ you

pub struct Me {
    pub user: User,
    /// the channels you follow, and those live now
    pub follows: Vec<User>,
    pub live: Vec<Stream>,
    /// Twitch didn't say which channels you follow
    pub no_follows: bool,
}

pub fn me() -> Result<Me, String> {
    // two places list them: the full list, which Twitch often refuses other apps ("service
    // error"), and its own sidebar's
    let d = gql_with(
        &format!(
            "query($i:PersonalSectionInput!){{currentUser{{{USER} follows(first:100,order:DESC){{edges{{node{{{USER}}}}}}}}} \
             personalSections(input:$i){{type items{{...on PersonalSectionChannel{{user{{{USER}}}}}}}}}}}"
        ),
        json!({ "i": { "sectionInputs": ["FOLLOWED_SECTION"], "recommendationContext": { "platform": "web" } } }),
        true,
        true,
    )?;
    let v = d.get("currentUser").filter(|v| !v.is_null()).ok_or("Twitch no longer accepts the sign-in. Sign in again in Settings.")?;
    let (follows, no_follows) = followed(&d);
    // who's live, asked like everything public
    let logins: Vec<String> = follows.iter().map(|u| u.login.clone()).collect();
    let live = if logins.is_empty() { vec![] } else { users(&logins)?.into_iter().filter_map(|(_, s)| s).collect() };
    Ok(Me { user: user(v), follows, live, no_follows })
}

/// The followed channels from both lists, and whether neither was there.
fn followed(d: &Value) -> (Vec<User>, bool) {
    let list = d.pointer("/currentUser/follows").filter(|v| !v.is_null());
    let side = d.get("personalSections").and_then(Value::as_array);
    let mut out: Vec<User> = nodes(list).into_iter().map(user).collect();
    for sec in side.into_iter().flatten().filter(|x| s(x, "type") == "FOLLOWED_SECTION") {
        out.extend(sec.get("items").and_then(Value::as_array).into_iter().flatten().filter_map(|i| i.get("user")).map(user));
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|u| !u.login.is_empty() && seen.insert(u.login.clone()));
    (out, list.is_none() && side.is_none())
}

/// Twitch emotes in groups: (whose, emotes as (id, name)).
pub type EmoteGroups = Vec<(String, Vec<(String, String)>)>;

fn emote_list(v: Option<&Value>) -> Vec<(String, String)> {
    v.and_then(Value::as_array).into_iter().flatten().map(|e| (s(e, "id"), s(e, "token"))).filter(|(i, t)| !i.is_empty() && !t.is_empty()).collect()
}

/// The Twitch emotes you can use: your own when signed in, else the global ones.
pub fn my_emotes() -> Result<EmoteGroups, String> {
    let d = gql_me("{currentUser{emoteSets{owner{displayName} emotes{id token}}} emoteSet(id:\"0\"){emotes{id token}}}", json!({}))?;
    let mut out: EmoteGroups = vec![];
    for set in d.pointer("/currentUser/emoteSets").and_then(Value::as_array).into_iter().flatten() {
        let name = set.pointer("/owner/displayName").and_then(Value::as_str).unwrap_or("Twitch").to_string();
        let list = emote_list(set.get("emotes"));
        match out.iter_mut().find(|g| g.0 == name) {
            Some(g) => g.1.extend(list),
            None => out.push((name, list)),
        }
    }
    if out.is_empty() {
        out.push(("Twitch".into(), emote_list(d.pointer("/emoteSet/emotes"))));
    }
    out.retain(|g| !g.1.is_empty());
    Ok(out)
}

/// Sends a chat message (signed in). Twitch says why when it drops one.
pub fn send_chat(channel_id: &str, text: &str, reply_to: Option<&str>) -> Result<(), String> {
    let nonce = format!("{:x}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
    let mut input = json!({ "channelID": channel_id, "message": text, "nonce": nonce });
    if let Some(r) = reply_to {
        input["replyParentMessageID"] = json!(r);
    }
    let d = gql_me("mutation($i:SendChatMessageInput!){sendChatMessage(input:$i){message{id} dropReason}}", json!({ "i": input }))?;
    match d.pointer("/sendChatMessage/dropReason").and_then(Value::as_str) {
        None => Ok(()),
        Some(r) => Err(format!("Twitch didn't post it: {}.", r.to_lowercase().replace('_', " "))),
    }
}

// ------------------------------------------------------------------ chat

/// (set, version) → (title, picture)
pub type Badges = std::collections::HashMap<(String, String), (String, String)>;

/// Global and channel badges.
pub fn badges(login: &str) -> Result<Badges, String> {
    let d = gql("query($l:String!){badges{setID version title imageURL(size:DOUBLE)} user(login:$l){broadcastBadges{setID version title imageURL(size:DOUBLE)}}}", json!({ "l": login }))?;
    let mut out = Badges::new();
    for list in [d.get("badges"), d.pointer("/user/broadcastBadges")] {
        for b in list.and_then(Value::as_array).into_iter().flatten() {
            out.insert((s(b, "setID"), s(b, "version")), (s(b, "title"), s(b, "imageURL")));
        }
    }
    Ok(out)
}

/// A replayed message and when it was sent (seconds into the recording).
pub type Replayed = (f64, crate::irc::Msg);

/// Chat messages of a recording from `at` seconds on (about a page of 50), oldest first, and
/// whether there are more after them.
pub fn replay(id: &str, at: f64) -> Result<(Vec<Replayed>, bool), String> {
    let q = "query($i:ID!,$t:Int!){video(id:$i){comments(contentOffsetSeconds:$t){edges{node{id contentOffsetSeconds commenter{id login displayName} message{userColor userBadges{setID version} fragments{text emote{emoteID}}}}} pageInfo{hasNextPage}}}}";
    let d = gql(q, json!({ "i": id, "t": at.max(0.0) as i64 }))?;
    let c = d.pointer("/video/comments").cloned().unwrap_or(Value::Null);
    let out = nodes(Some(&c))
        .into_iter()
        .map(|v| {
            let m = v.get("message").cloned().unwrap_or(Value::Null);
            let who = |k: &str| v.pointer(&format!("/commenter/{k}")).and_then(Value::as_str).unwrap_or("").to_string();
            let mut msg = crate::irc::Msg {
                id: s(v, "id"),
                user_id: who("id"),
                login: who("login"),
                name: who("displayName"),
                color: crate::irc::parse_color(&s(&m, "userColor")),
                badges: m.get("userBadges").and_then(Value::as_array).into_iter().flatten().map(|b| (s(b, "setID"), s(b, "version"))).filter(|b| !b.0.is_empty()).collect(),
                ..Default::default()
            };
            for f in m.get("fragments").and_then(Value::as_array).into_iter().flatten() {
                let text = s(f, "text");
                let from = msg.text.chars().count();
                msg.text.push_str(&text);
                if let Some(e) = f.pointer("/emote/emoteID").and_then(Value::as_str) {
                    msg.emotes.push((from, from + text.chars().count(), e.to_string()));
                }
            }
            (v.get("contentOffsetSeconds").and_then(Value::as_f64).unwrap_or(0.0), msg)
        })
        .collect();
    Ok((out, c.pointer("/pageInfo/hasNextPage").and_then(Value::as_bool).unwrap_or(false)))
}

// ------------------------------------------------------------------ playback

/// The token Twitch's video servers want: (token, signature). `player`: which of Twitch's
/// players asks (they don't all get ads). `auth`: as you.
pub fn live_token(login: &str, player: &str, platform: &str, auth: bool) -> Result<(String, String), String> {
    let q = "query($l:String!,$p:String!,$f:String!){streamPlaybackAccessToken(channelName:$l,params:{platform:$f,playerBackend:\"mediaplayer\",playerType:$p}){value signature}}";
    let d = gql_as(q, json!({ "l": login, "p": player, "f": platform }), auth)?;
    token(d.get("streamPlaybackAccessToken"))
}

pub fn vod_token(id: &str, auth: bool) -> Result<(String, String), String> {
    let q = "query($i:ID!){videoPlaybackAccessToken(id:$i,params:{platform:\"web\",playerBackend:\"mediaplayer\",playerType:\"site\"}){value signature}}";
    token(gql_as(q, json!({ "i": id }), auth)?.get("videoPlaybackAccessToken"))
}

fn token(v: Option<&Value>) -> Result<(String, String), String> {
    let v = v.filter(|v| !v.is_null()).ok_or("Twitch didn't allow playing this.")?;
    Ok((s(v, "value"), s(v, "signature")))
}

/// A clip's video files: (height, frame rate, URL), best first.
pub fn clip_files(slug: &str) -> Result<Vec<(u32, u32, String)>, String> {
    let q = "query($s:ID!){clip(slug:$s){playbackAccessToken(params:{platform:\"web\",playerBackend:\"mediaplayer\",playerType:\"site\"}){signature value} videoQualities{quality frameRate sourceURL}}}";
    let d = gql(q, json!({ "s": slug }))?;
    let c = d.get("clip").filter(|c| !c.is_null()).ok_or("This clip is gone.")?;
    let (value, sig) = token(c.get("playbackAccessToken"))?;
    let mut out: Vec<(u32, u32, String)> = c
        .get("videoQualities")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|v| (s(v, "quality").parse().unwrap_or(0), v.get("frameRate").and_then(Value::as_f64).unwrap_or(30.0).round() as u32, format!("{}?sig={}&token={}", s(v, "sourceURL"), enc(&sig), enc(&value))))
        .filter(|f| f.2.starts_with("https://"))
        .collect();
    out.sort_by_key(|f| std::cmp::Reverse(f.0));
    if out.is_empty() { Err("This clip has no video.".into()) } else { Ok(out) }
}

/// The preview pictures of a recording's seek bar.
#[derive(Clone, Debug, Default)]
pub struct Storyboard {
    base: String,
    sheets: Vec<String>,
    every: f64,
    cols: u32,
    rows: u32,
    pub w: u32,
    pub h: u32,
}

impl Storyboard {
    pub fn load(url: &str) -> Option<Storyboard> {
        if !url.starts_with("https://") {
            return None;
        }
        let v = get_json(url).ok()?;
        let b = v.as_array()?.iter().max_by_key(|b| n(b, "width"))?.clone();
        let sb = Storyboard {
            base: url.rsplit_once('/')?.0.to_string(),
            sheets: b.get("images")?.as_array()?.iter().filter_map(|i| i.as_str().map(str::to_string)).collect(),
            every: b.get("interval").and_then(Value::as_f64)?,
            cols: n(&b, "cols") as u32,
            rows: n(&b, "rows") as u32,
            w: n(&b, "width") as u32,
            h: n(&b, "height") as u32,
        };
        (sb.every > 0.0 && sb.cols > 0 && sb.rows > 0 && sb.w > 0 && sb.h > 0).then_some(sb)
    }

    /// The sheet with the picture for second `t`, and its column and row there.
    pub fn frame(&self, t: f64) -> Option<(String, u32, u32)> {
        let i = (t.max(0.0) / self.every) as u32;
        let sheet = self.sheets.get((i / (self.cols * self.rows)) as usize)?;
        let k = i % (self.cols * self.rows);
        Some((format!("{}/{sheet}", self.base), k % self.cols, k / self.cols))
    }
}

// ------------------------------------------------------------------ links

#[derive(Debug, PartialEq)]
pub enum Link {
    Channel(String),
    Video(String, f64),
    Clip(String),
    Category(String),
}

pub fn is_login(l: &str) -> bool {
    (2..=25).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A twitch.tv link, as something the app can open.
pub fn parse_link(text: &str) -> Option<Link> {
    let t = text.trim();
    let t = t.strip_prefix("https://").or_else(|| t.strip_prefix("http://")).unwrap_or(t);
    let (host, rest) = t.split_once('/')?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let path = path.split('#').next().unwrap_or("");
    let seg: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let slug = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    match host.to_ascii_lowercase().as_str() {
        "clips.twitch.tv" => seg.first().filter(|s| slug(s)).map(|s| Link::Clip(s.to_string())),
        "twitch.tv" | "www.twitch.tv" | "m.twitch.tv" => match seg.as_slice() {
            ["videos", id, ..] if id.bytes().all(|b| b.is_ascii_digit()) => {
                let t = query.split('&').find_map(|p| p.strip_prefix("t=")).map(parse_offset).unwrap_or(0.0);
                Some(Link::Video(id.to_string(), t))
            }
            ["directory", "category" | "game", s, ..] if slug(s) => Some(Link::Category(s.to_string())),
            [_, "clip", s, ..] if slug(s) => Some(Link::Clip(s.to_string())),
            ["directory" | "videos" | "settings" | "search" | "downloads" | "p" | "jobs" | "turbo" | "subscriptions" | "wallet" | "drops", ..] => None,
            [l, ..] if is_login(l) => Some(Link::Channel(l.to_ascii_lowercase())),
            _ => None,
        },
        _ => None,
    }
}

/// "1h2m3s" in seconds.
fn parse_offset(t: &str) -> f64 {
    let (mut total, mut num) = (0.0, 0.0);
    for c in t.chars() {
        match c {
            '0'..='9' => num = num * 10.0 + (c as u8 - b'0') as f64,
            'h' => total += std::mem::take(&mut num) * 3600.0,
            'm' => total += std::mem::take(&mut num) * 60.0,
            's' => total += std::mem::take(&mut num),
            _ => return 0.0,
        }
    }
    total + num
}

// ------------------------------------------------------------------ wording

/// 1234 → "1.2K"
pub fn short(n: u64) -> String {
    let f = |v: f64, u: &str| {
        let t = if v < 100.0 { format!("{v:.1}") } else { format!("{v:.0}") };
        format!("{}{u}", t.trim_end_matches(".0"))
    };
    match n {
        0..=999 => n.to_string(),
        1000..=999_499 => f(n as f64 / 1e3, "K"),
        _ => f(n as f64 / 1e6, "M"),
    }
}

/// "1 viewer", "12K viewers".
pub fn viewers(n: u64) -> String {
    format!("{} viewer{}", short(n), if n == 1 { "" } else { "s" })
}

pub fn ago(ts: i64) -> String {
    if ts == 0 {
        return String::new();
    }
    let d = (chrono::Utc::now().timestamp() - ts).max(0);
    let (v, u) = match d {
        0..=59 => return "just now".into(),
        60..=3599 => (d / 60, "minute"),
        3600..=86_399 => (d / 3600, "hour"),
        86_400..=2_591_999 => (d / 86_400, "day"),
        2_592_000..=31_535_999 => (d / 2_592_000, "month"),
        _ => (d / 31_536_000, "year"),
    };
    format!("{v} {u}{} ago", if v == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_from_either_list() {
        let u = |l: &str| json!({ "id": "1", "login": l, "displayName": l });
        let side = json!([{ "type": "FOLLOWED_SECTION", "items": [{ "user": u("a") }, {}, { "user": u("b") }] }, { "type": "RECOMMENDED_SECTION", "items": [{ "user": u("ad") }] }]);
        let names = |d: Value| { let (f, none) = followed(&d); (f.into_iter().map(|u| u.login).collect::<Vec<_>>(), none) };
        assert_eq!(names(json!({ "currentUser": { "follows": null }, "personalSections": side })), (vec!["a".to_string(), "b".into()], false));
        assert_eq!(names(json!({ "currentUser": { "follows": { "edges": [{ "node": u("c") }, { "node": u("a") }] } }, "personalSections": side })).0, ["c", "a", "b"]);
        assert_eq!(names(json!({ "currentUser": { "follows": null }, "personalSections": null })), (vec![], true));
        assert_eq!(names(json!({ "currentUser": { "follows": { "edges": [] } }, "personalSections": [] })), (vec![], false));
    }

    /// With the sign-in saved by the app; prints only counts.
    #[test]
    #[ignore]
    fn my_follows() {
        crate::auth::load();
        let m = me().unwrap();
        println!("follows {}, live {}, refused {}", m.follows.len(), m.live.len(), m.no_follows);
        let top = browse().unwrap().0;
        println!("recordings of live streams: {} of 6", top.iter().take(6).filter(|s| channel(&s.user.login).unwrap().live.is_some_and(|l| l.vod.is_some())).count());
        println!("emote groups {}", my_emotes().unwrap().len());
    }

    #[test]
    fn links() {
        assert_eq!(parse_link("https://www.twitch.tv/xQc"), Some(Link::Channel("xqc".into())));
        assert_eq!(parse_link("twitch.tv/videos/123?t=1h2m3s"), Some(Link::Video("123".into(), 3723.0)));
        assert_eq!(parse_link("https://clips.twitch.tv/Some-Slug_1"), Some(Link::Clip("Some-Slug_1".into())));
        assert_eq!(parse_link("https://www.twitch.tv/a_b/clip/Slug?x=1"), Some(Link::Clip("Slug".into())));
        assert_eq!(parse_link("https://www.twitch.tv/directory/category/just-chatting"), Some(Link::Category("just-chatting".into())));
        assert_eq!(parse_link("https://www.twitch.tv/directory"), None);
        assert_eq!(parse_link("https://example.com/xqc"), None);
        assert_eq!(parse_link("just words"), None);
    }

    #[test]
    fn numbers() {
        assert_eq!(short(999), "999");
        assert_eq!(short(1200), "1.2K");
        assert_eq!(short(12_000), "12K");
        assert_eq!(short(230_110), "230K");
        assert_eq!(short(12_709_123), "12.7M");
    }

    /// Asks the real Twitch: `cargo test -- --ignored twitch_answers --nocapture`
    #[test]
    #[ignore]
    fn twitch_answers() {
        let (streams, games) = browse().unwrap();
        println!("browse: {} streams, {} categories", streams.len(), games.len());
        assert!(!games.is_empty() && streams.len() > 40);
        let c = category_page(&games[0].slug, false, "").unwrap();
        println!("category {}: {} streams, {} clips, {} videos", c.info.name, c.streams.len(), c.clips.len(), c.videos.len());
        assert!(!c.videos.is_empty());
        let few = category_page(&games[0].slug, true, "FR").unwrap();
        assert!(few.streams.len() > 2 && few.streams[0].viewers <= few.streams[1].viewers);
        assert!(!tag_streams("Français", "FR").unwrap().is_empty());
        assert!(!category_clips(&games[0].slug, Period::Month).unwrap().is_empty());
        let tagged = tag_streams("English", "").unwrap();
        println!("tag English: {} streams", tagged.len());
        assert!(tagged.len() > 10);
        let sched = channel("lirik").unwrap().schedule;
        println!("lirik's schedule: {sched:?}");
        let v = channel("gothamchess").unwrap();
        println!("gothamchess: {} uploads, {} popular", v.uploads.len(), popular_videos("gothamchess").unwrap().len());
        if let Some(rec) = v.videos.first() {
            println!("chapters of {}: {:?}", rec.id, chapters(&rec.id).unwrap());
        }
        let s = streams.first().or(c.streams.first()).unwrap().clone();
        println!("{s:?}");
        let ch = channel(&s.user.login).unwrap();
        println!("channel {}: {} videos, {} highlights, {} panels, live {}", ch.user.name, ch.videos.len(), ch.highlights.len(), ch.panels.len(), ch.live.is_some());
        println!("clips: {}", clips(&s.user.login, Period::Week).unwrap().len());
        let r = search(&s.user.login).unwrap();
        println!("search: {} channels, {} categories", r.channels.len(), r.categories.len());
        println!("badges: {}", badges(&s.user.login).unwrap().len());
        println!("users: {:?}", users(&[s.user.login.clone()]).unwrap().len());
        let (who, joined, followers) = person(&s.user.login).unwrap();
        println!("person: {} joined {joined}, {followers} followers", who.name);
        assert!(joined > 1_100_000_000);
    }
}
