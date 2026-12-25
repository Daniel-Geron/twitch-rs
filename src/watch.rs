//! The watch page: the video (an mpv child window placed over a rect we reserve), our own
//! controls, chat beside it, what's known about the channel under it, the mini player and
//! full screen.

use crate::app::{Act, App, Msg, Page, spawn};
use crate::bidi;
use crate::chat::{self, Chat, Layer};
use crate::download::Item;
use crate::emotes::From;
use crate::images::Glow;
use crate::player::Source;
use crate::store::Animate;
use crate::theme::{self, bold, font, icon, icon_font};
use crate::tw::{self, ago, short};
use crate::views::{appear, bidi_label, centered_note, fresh, hover_fade, icon_button, lerp_color, line_at, open_link, pill, quality_label, spinner, text_w};
use egui::{Align2, Color32, Id, Key, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use std::sync::Arc;

const CONTROLS_H: f32 = 58.0;
const LIVE: Color32 = theme::hex(0xff4e55);

pub fn clock(t: f64) -> String {
    let t = t.max(0.0) as u64;
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, (t / 60) % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

/// What the controls need from the player, copied out once per frame.
#[derive(Clone, Default)]
struct Snap {
    has_player: bool,
    time: f64,
    duration: f64,
    paused: bool,
    speed: f64,
    volume: f64,
    muted: bool,
    eof: bool,
    loading: bool,
    buffering: bool,
    cache_end: f64,
    error: Option<String>,
    qualities: Vec<(String, u32)>,
    playing: String,
    /// a live stream (at its live edge, or rewound)
    live: bool,
    behind: bool,
    /// it can be rewound
    rewinds: bool,
    /// a downloaded file
    file: bool,
}

impl Snap {
    /// At the live edge of a live stream.
    fn edge(&self) -> bool {
        self.live && !self.behind
    }
}

impl App {
    fn snap(&self) -> Snap {
        let Some(p) = &self.player else { return Snap { error: self.player_error.clone(), ..Default::default() } };
        let Some(n) = &self.now else { return Snap::default() };
        let (up, behind) = (n.uptime(), n.behind());
        let known = n.video.as_ref().map(|v| v.secs).or(n.clip.as_ref().map(|c| c.secs)).unwrap_or(0.0);
        p.snapshot(|s| Snap {
            has_player: true,
            // at the live edge the seek bar spans what was streamed, and we're at its end
            time: if n.live && !behind { up } else { s.time },
            duration: if n.live { up } else if s.duration > 0.0 { s.duration } else { known },
            paused: s.paused,
            speed: s.speed,
            volume: s.volume,
            muted: s.muted,
            eof: s.eof,
            loading: s.loading,
            buffering: s.buffering,
            cache_end: if n.live && !behind { 0.0 } else { s.cache_end },
            error: s.error.clone().or_else(|| self.player_error.clone()),
            qualities: s.qualities.clone(),
            playing: s.playing.clone(),
            live: n.live,
            behind,
            rewinds: n.live_vod.is_some(),
            file: n.file().is_some(),
        })
    }

    /// What the pop-out's bar shows.
    pub fn popout_info(&self) -> Option<crate::popout::Info> {
        let (n, _) = (self.now.as_ref()?, self.player.as_ref()?);
        let st = self.snap();
        // (in small steps: it's painted again for each)
        let part = if st.edge() { 1.0 } else if st.duration > 0.0 { ((st.time / st.duration).clamp(0.0, 1.0) * 2000.0).round() as f32 / 2000.0 } else { 0.0 };
        Some(crate::popout::Info {
            title: format!("{}: {}", n.user.name, n.title),
            paused: st.paused,
            status: if st.edge() { "LIVE".into() } else { format!("{} / {}", clock(st.time), clock(st.duration)) },
            part,
            duration: st.duration.round(),
            can_seek: st.duration > 0.0 && (!st.live || st.rewinds),
            volume: if st.muted { 0.0 } else { (st.volume / 100.0).clamp(0.0, 1.0) as f32 },
        })
    }

    /// Splits chat off `r`: (the rest, chat).
    fn split_chat(&self, r: Rect) -> (Rect, Option<Rect>) {
        if !self.settings.chat_open || self.chat.is_none() || r.width() < 640.0 {
            return (r, None);
        }
        let w = self.settings.chat_width.clamp(260.0, (r.width() * 0.5).min(700.0));
        if self.settings.chat_left {
            let x = r.left() + w;
            (Rect::from_min_max(pos2(x, r.top()), r.max), Some(Rect::from_min_max(r.min, pos2(x, r.bottom()))))
        } else {
            let x = r.right() - w;
            (Rect::from_min_max(r.min, pos2(x, r.bottom())), Some(Rect::from_min_max(pos2(x, r.top()), r.max)))
        }
    }

    pub fn watch_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        if self.now.is_none() {
            centered_note(ui, p, icon::PLAY, "Nothing playing", "Pick a stream to watch.");
            return;
        }
        let (r, chat) = self.split_chat(ui.max_rect());
        let theater = self.settings.theater;
        let pad = if theater { 0.0 } else { 20.0 };
        let w = r.width() - pad * 2.0;
        // as big as fits, with the title still in view below (theater: just the controls)
        let h = (w * 9.0 / 16.0).min(r.height() - CONTROLS_H - if theater { 0.0 } else { 108.0 }).max(180.0);
        // narrowed to 16:9 when the height is the limit, so there are no bars at its sides
        let vw = if theater { w } else { (h * 16.0 / 9.0).min(w) };
        let video = Rect::from_min_size(pos2(r.center().x - vw / 2.0, r.top() + if theater { 0.0 } else { 6.0 }), vec2(vw, h));
        let controls = Rect::from_min_size(pos2(video.left(), video.bottom()), vec2(vw, CONTROLS_H));
        let info = Rect::from_min_max(pos2(video.left() + if theater { 20.0 } else { 0.0 }, controls.bottom()), pos2(video.right() - if theater { 20.0 } else { 0.0 }, r.bottom()));

        // ambient light: the video's colors glow around the player (not in theater mode,
        // where the player spans the page)
        let mut glow = None;
        if self.settings.ambient && !theater && self.popout.is_none() {
            if let Some(g) = self.ambient_glow(ui.ctx()) {
                let whole = Rect::from_min_max(video.min, controls.max);
                // it reaches up behind the top bar (which has no fill), so there's no hard
                // edge where the page starts
                let whole_page = ui.max_rect();
                let bounds = Rect::from_min_max(pos2(whole_page.left(), ui.ctx().content_rect().top()), whole_page.max);
                let mut painter = ui.painter().clone();
                painter.set_clip_rect(bounds);
                let strength = if p.dark { 0.6 } else { 0.4 };
                crate::look::ambient(&painter, whole, video, bounds, &g, strength, p.dark);
                glow = Some((whole, video, bounds, g, strength));
            }
        }
        self.video_area(ui, video, acts);
        self.controls_in_glow = glow.is_some();
        self.controls(ui, controls, false, acts);
        self.controls_in_glow = false;

        if info.height() > 10.0 {
            // the wheel over the player scrolls the page under it, like anywhere else (unless
            // it's set to change the volume); popups over the player keep their own wheel
            let wheel = ui.input(|i| i.smooth_scroll_delta.y);
            let hover = ui.input(|i| i.pointer.hover_pos());
            let over_player = !self.settings.wheel_volume
                && hover.is_some_and(|pos| Rect::from_min_max(video.min, controls.max).contains(pos))
                && ui.ctx().layer_id_at(hover.unwrap_or_default()).is_none_or(|l| l.order == egui::Order::Background);
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(info).id_salt("watch-info"));
            c.set_clip_rect(info);
            if self.page_fade < 1.0 {
                c.multiply_opacity(self.page_fade);
            }
            let key = Id::new("info-offset");
            let mut area = egui::ScrollArea::vertical().id_salt(("info", self.now.as_ref().map(|n| n.user.login.clone()))).auto_shrink([false, false]);
            if over_player && wheel != 0.0 {
                // (offset, how far it can scroll) as of the last frame: never ask for an offset
                // past the end, or the column bounces as egui pulls it back
                let (prev, room): (f32, f32) = ui.data(|d| d.get_temp(key)).unwrap_or((0.0, 0.0));
                let target = (prev - wheel).clamp(0.0, room.max(0.0));
                if (target - prev).abs() > 0.1 {
                    area = area.vertical_scroll_offset(target);
                }
            }
            let out = area.show(&mut c, |ui| {
                ui.set_width(info.width() - 6.0);
                self.info(ui, acts);
            });
            let offset = out.state.offset().y;
            ui.data_mut(|d| d.insert_temp(key, (offset, out.content_size.y - out.inner_rect.height())));
            // scrolled: the column's top edge, under the player, fades instead of cutting off
            let amb = glow.as_ref().map(|(w, h, b, g, s)| crate::look::Ambient { glow_rect: *w, hole: *h, bounds: *b, glow: g, strength: *s, dark: p.dark });
            let strip = Rect::from_min_size(info.min, vec2(info.width(), 28.0));
            crate::look::fade_top(ui.painter(), strip, p.bg, self.backdrop.as_ref(), amb.as_ref(), (offset / 28.0).min(1.0));
        }
        if let Some(cr) = chat {
            self.chat_panel(ui, cr, acts);
        }
    }

    /// The glow's colors: the video's at this moment (from the seek bar's preview frames),
    /// else its picture's; a change fades in over a moment.
    fn ambient_glow(&mut self, ctx: &egui::Context) -> Option<Arc<Glow>> {
        let n = self.now.as_ref()?;
        let (id, live, thumb, board) = (n.key().to_string(), n.live, fresh(&n.thumb), n.storyboard.clone());
        let st = self.snap();
        let frame = board.filter(|_| !live && st.duration > 0.0).and_then(|sb| {
            let (url, col, row) = sb.frame(st.time)?;
            self.images.glow_tile(&url, col, row, sb.w, sb.h).map(|g| (format!("{id}|{url}#{col}.{row}"), g))
        });
        let target = frame.or_else(|| self.images.glow(&thumb).map(|g| (format!("{id}|{thumb}"), g)));
        let now = ctx.input(|i| i.time);
        if let Some((key, g)) = target {
            if key != self.glow_key {
                // a new video starts from its own colors, not the last one's
                self.glow_from = if self.glow_key.starts_with(&format!("{id}|")) { self.glow_shown.clone() } else { None };
                self.glow_key = key;
                self.glow_to = Some(g);
                self.glow_since = now;
            }
        }
        let to = self.glow_to.clone()?;
        let k = ((now - self.glow_since) / 0.9) as f32;
        let shown = match &self.glow_from {
            Some(from) if k < 1.0 => {
                ctx.request_repaint();
                Arc::new(Glow::mix(from, &to, k * k * (3.0 - 2.0 * k)))
            }
            _ => to,
        };
        self.glow_shown = Some(shown.clone());
        Some(shown)
    }

    /// The video rect: mpv draws here. Clicks and the wheel come to us (the video window is
    /// input-transparent).
    fn video_area(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let p = self.pal;
        // (full screen with the video showing: nothing under the bars mpv draws, so their
        // see-through parts stay see-through)
        if !(self.fullscreen && self.overlay_video) {
            ui.painter().rect_filled(r, 0.0, Color32::BLACK);
        }
        let c = r.center();
        let (say, sub) = (Color32::from_gray(225), Color32::from_gray(150));
        if self.popout.is_some() {
            ui.painter().text(c - vec2(0.0, 52.0), Align2::CENTER_CENTER, icon::POPOUT, icon_font(34.0), sub);
            ui.painter().text(c - vec2(0.0, 10.0), Align2::CENTER_CENTER, "Playing in the pop-out player", bold(16.0), say);
            if pill(ui, Rect::from_center_size(c + vec2(0.0, 32.0), vec2(150.0, 34.0)), "Bring it back", true, p).clicked() {
                acts.push(Act::PopIn);
            }
            return;
        }
        let st = self.snap();
        let ended = st.edge() && self.status.ended && st.eof;
        if st.error.is_some() || ended {
            let text = st.error.clone().unwrap_or_default();
            ui.painter().text(c - vec2(0.0, 40.0), Align2::CENTER_CENTER, if ended { "The stream has ended" } else { "This can't be played" }, bold(19.0), say);
            let g = bidi::galley(ui.painter(), &text, font(14.0), sub, (r.width() - 60.0).max(50.0), 2);
            let half = g.size().x / 2.0;
            ui.painter().galley(pos2(bidi::draw_x(&g, c.x - half, c.x + half), c.y - 16.0), g, sub);
            let dark = theme::pal(true);
            let b = |x: f32| Rect::from_center_size(c + vec2(x, 44.0), vec2(150.0, 34.0));
            if ended && st.rewinds {
                if pill(ui, b(-82.0), "Watch from the start", true, dark).clicked() {
                    acts.push(Act::FromStart);
                }
            } else if pill(ui, b(-82.0), "Try again", true, dark).clicked() {
                acts.push(Act::Reload);
            }
            if st.file {
                if pill(ui, b(82.0), "Downloads", false, dark).clicked() {
                    acts.push(Act::Go(Page::Downloads));
                }
            } else if pill(ui, b(82.0), "Go to the channel", false, dark).clicked() {
                if let Some(n) = &self.now {
                    acts.push(Act::Channel(n.user.login.clone()));
                }
            }
            return;
        }
        // until the first frame: what it's about to show, dimmed
        if st.loading && !self.fullscreen {
            let thumb = self.now.as_ref().map(|n| fresh(&n.thumb)).unwrap_or_default();
            if !thumb.is_empty() && self.images.get(&thumb, 440).is_some() {
                self.picture(ui, r, &thumb, 440, 0);
                ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(150));
            }
            spinner(ui, c, theme::pal(true));
        } else if !self.fullscreen && self.only_sound() {
            self.sound_picture(ui, r);
        } else {
            self.video_rect = Some(r);
        }
        let resp = ui.interact(r, Id::new("video"), Sense::click());
        if resp.double_clicked() {
            let on = !self.fullscreen;
            self.set_fullscreen(on);
            if let Some(pl) = &self.player {
                pl.toggle_pause(); // undo the first click's pause
            }
        } else if resp.clicked() {
            self.toggle_pause();
        }
        if resp.hovered() && self.settings.wheel_volume {
            let dy = wheel(ui);
            if dy != 0.0 {
                self.change_volume(if dy > 0.0 { 5.0 } else { -5.0 });
            }
        }
        // no copy of the stream without ads right now
        if st.edge() && self.status.waiting {
            egui::Area::new(Id::new("ad-note")).order(egui::Order::Foreground).interactable(false).pivot(Align2::CENTER_CENTER).fixed_pos(c).show(ui.ctx(), |ui| {
                egui::Frame::new().fill(Color32::from_gray(20)).inner_margin(egui::Margin::symmetric(22, 16)).show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(icon::SHIELD).font(icon_font(18.0)).color(theme::pal(true).accent));
                        ui.label(egui::RichText::new("Ad break. The stream continues in a moment.").font(bold(15.0)).color(say));
                    });
                });
            });
        }
    }

    fn only_sound(&self) -> bool {
        self.now.as_ref().is_some_and(|n| n.source.only_sound())
    }

    /// In place of the video when there's only sound: the broadcast's picture, dimmed.
    fn sound_picture(&mut self, ui: &mut Ui, r: Rect) {
        let thumb = self.now.as_ref().map(|n| fresh(&n.thumb)).unwrap_or_default();
        ui.painter().rect_filled(r, 0.0, Color32::BLACK);
        if !thumb.is_empty() && self.images.get(&thumb, 440).is_some() {
            self.picture(ui, r, &thumb, 440, 0);
            ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(150));
        }
        ui.painter().text(r.center(), Align2::CENTER_CENTER, icon::AUDIO, icon_font((r.height() * 0.12).clamp(24.0, 52.0)), Color32::from_gray(225));
    }

    fn seekbar(&mut self, ui: &mut Ui, r: Rect, st: &Snap, acts: &mut Vec<Act>) {
        let p = self.pal;
        let resp = ui.interact(r, Id::new("seekbar"), Sense::click_and_drag());
        let hot = resp.hovered() || resp.dragged();
        // the track thickens and the knob grows in smoothly on hover
        let grow = ui.ctx().animate_bool_with_time_and_easing(Id::new("seek-grow"), hot, 0.14, egui::emath::easing::cubic_out);
        let h = 3.5 + 2.5 * grow;
        let track = Rect::from_center_size(pos2(r.center().x, r.top() + 7.0), vec2(r.width(), h));
        let dur = st.duration.max(0.001);
        let x_of = |t: f64| track.left() + (t / dur).clamp(0.0, 1.0) as f32 * track.width();
        let dark = p.dark || self.fullscreen;
        ui.painter().rect_filled(track, 2.0, if dark { Color32::from_white_alpha(50) } else { theme::hex(0xcfcfcf) });
        if st.cache_end > st.time {
            let br = Rect::from_min_max(pos2(x_of(st.time), track.top()), pos2(x_of(st.cache_end), track.bottom()));
            ui.painter().rect_filled(br, 0.0, if dark { Color32::from_white_alpha(80) } else { theme::hex(0xa8a8a8) });
        }
        let drag_t = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.drag_stopped() || resp.clicked()).map(|pp| ((pp.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * dur);
        let shown = drag_t.unwrap_or(st.time);
        ui.painter().rect_filled(Rect::from_min_max(track.min, pos2(x_of(shown), track.bottom())), 2.0, p.accent);
        // a recording's chapters: small gaps in the track where each starts
        let chapters = if st.live { vec![] } else { self.now.as_ref().map(|n| n.chapters.clone()).unwrap_or_default() };
        let gap = if dark { Color32::from_black_alpha(200) } else { Color32::WHITE };
        for c in chapters.iter().skip(1) {
            let x = x_of(c.start);
            ui.painter().rect_filled(Rect::from_min_max(pos2(x - 1.0, track.top()), pos2(x + 1.0, track.bottom())), 0.0, gap);
        }
        if grow > 0.01 {
            let press = if resp.dragged() { 1.15 } else { 1.0 };
            ui.painter().circle_filled(pos2(x_of(shown), track.center().y), 7.0 * grow * press, p.accent);
        }
        if let Some(hp) = resp.hover_pos().filter(|_| st.duration > 0.0) {
            let t = ((hp.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * dur;
            let mut tip = clock(t);
            if let Some(c) = chapters.iter().rev().find(|c| c.start <= t) {
                tip = format!("{}  •  {tip}", c.name);
            }
            if st.live {
                tip = if !st.rewinds { "This stream can't be rewound".into() } else if t > dur - 30.0 { "Live".into() } else { format!("{tip}  (−{})", clock(dur - t)) };
            }
            // a preview frame from the recording's storyboard, when Twitch has one
            let board = self.now.as_ref().and_then(|n| n.storyboard.clone());
            let frame = board.and_then(|sb| {
                let (url, col, row) = sb.frame(t)?;
                let tex = self.images.get(&url, 4096)?;
                let sz = tex.size_vec2();
                let (cw, ch) = (sb.w as f32 / sz.x, sb.h as f32 / sz.y);
                let uv = Rect::from_min_size(pos2(col as f32 * cw, row as f32 * ch), vec2(cw, ch));
                (uv.max.x <= 1.01 && uv.max.y <= 1.01).then(|| (tex, uv, vec2(sb.w as f32, sb.h as f32) * (200.0 / sb.w as f32)))
            });
            // centered over the pointer with its bottom just above the track, kept inside the
            // player, never wrapped
            let w = text_w(ui, &tip, bold(13.0)).max(frame.as_ref().map_or(0.0, |f| f.2.x)) + 16.0;
            let cx = hp.x.clamp(track.left() + w / 2.0, (track.right() - w / 2.0).max(track.left() + w / 2.0));
            let area = egui::Area::new(Id::new("seek-tip")).order(egui::Order::Tooltip).interactable(false).pivot(Align2::CENTER_BOTTOM).fixed_pos(pos2(cx, track.top() - 12.0));
            let shown = area.show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    if let Some((tex, uv, size)) = &frame {
                        let (r, _) = ui.allocate_exact_size(*size, Sense::hover());
                        egui::Image::new(tex).uv(*uv).corner_radius(6).paint_at(ui, r);
                    }
                    ui.label(egui::RichText::new(tip).font(bold(13.0)));
                });
            });
            // over full screen's see-through bars, mpv draws it along with them (a hole in the
            // video for our own copy would show a second one, lagging behind)
            if self.fullscreen && self.overlay_video {
                self.seek_tip = Some(shown.response.rect.expand(2.0));
            }
        }
        if resp.drag_stopped() || resp.clicked() {
            if let Some(t) = drag_t {
                acts.push(Act::Seek(t));
            }
        }
    }

    pub fn controls(&mut self, ui: &mut Ui, r: Rect, compact: bool, acts: &mut Vec<Act>) {
        let p = self.pal;
        let st = self.snap();
        if self.fullscreen {
            // over the video, the bar is a shade the caller drew (or solid until it shows)
            if !self.overlay_video {
                ui.painter().rect_filled(r, 0.0, Color32::from_black_alpha(235));
            }
        } else if !self.controls_in_glow {
            ui.painter().rect_filled(r, 0.0, p.bg);
        }
        let fg = if self.fullscreen { Color32::WHITE } else { p.text };
        let pal = if self.fullscreen { theme::pal(true) } else { p };
        let inset = if self.settings.theater || self.fullscreen { 10.0 } else { 0.0 };
        self.seekbar(ui, Rect::from_min_size(r.min + vec2(inset, 0.0), vec2(r.width() - inset * 2.0, 16.0)), &st, acts);
        let row_y = r.top() + 16.0 + (r.height() - 16.0) / 2.0;
        let b = |x: f32| Rect::from_center_size(pos2(x, row_y), vec2(38.0, 38.0));
        let mut x = r.left() + 22.0 + inset;
        let again = st.eof && !st.live;
        let tip = if again { "Play again" } else if st.paused { "Play (k)" } else { "Pause (k)" };
        if morph_button(ui, b(x), "play-morph", if again { (icon::REFRESH, icon::REFRESH) } else { (icon::PAUSE, icon::PLAY) }, st.paused || again, 18.0, pal, fg, tip).clicked() {
            self.toggle_pause();
        }
        x += 40.0;
        let silent = st.muted || st.volume == 0.0;
        if morph_button(ui, b(x), "mute-morph", (icon::VOLUME, icon::MUTE), silent, 17.0, pal, fg, "Mute (m)").clicked() {
            if let Some(pl) = &self.player {
                pl.toggle_mute();
            }
        }
        x += 24.0;
        // a narrow player keeps room for the time: no volume slider (↑ / ↓ and mute still work)
        let narrow = r.width() < 760.0;
        if !compact && !narrow {
            let vr = Rect::from_min_size(pos2(x, row_y - 10.0), vec2(80.0, 20.0));
            let vresp = ui.interact(vr, Id::new("vol"), Sense::click_and_drag());
            let track = Rect::from_center_size(vr.center(), vec2(vr.width(), 3.0));
            ui.painter().rect_filled(track, 2.0, Color32::from_gray(if pal.dark { 90 } else { 200 }));
            let frac = if st.muted { 0.0 } else { (st.volume / 100.0).clamp(0.0, 1.0) as f32 };
            ui.painter().rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * frac, track.bottom())), 2.0, fg);
            ui.painter().circle_filled(pos2(track.left() + track.width() * frac, track.center().y), 6.0, fg);
            if let Some(pp) = vresp.interact_pointer_pos().filter(|_| vresp.dragged() || vresp.clicked()) {
                let v = (((pp.x - track.left()) / track.width()).clamp(0.0, 1.0) * 100.0).round() as f64;
                if let Some(pl) = &self.player {
                    pl.set("volume", json!(v));
                    pl.set("mute", json!(false));
                }
                self.settings.volume = v;
                self.settings_dirty = true;
            }
            x += 92.0;
        } else {
            x += 16.0;
        }
        if st.loading || st.buffering {
            spinner(ui, pos2(x + 8.0, row_y), pal);
            x += 26.0;
        }
        // live: how long it's been on, or how far behind you are, and the way to the other end
        let mut status = if st.edge() { clock(st.duration) } else { format!("{} / {}", clock(st.time), clock(st.duration)) };
        if st.edge() && st.duration <= 0.0 {
            status.clear();
        }
        if st.live && !compact {
            if st.behind {
                let lr = Rect::from_min_size(pos2(x, row_y - 15.0), vec2(80.0, 30.0));
                if pill(ui, lr, "Go live", true, pal).on_hover_text("Jump to the live broadcast").clicked() {
                    acts.push(Act::GoLive);
                }
                x += 90.0;
            } else {
                ui.painter().circle_filled(pos2(x + 5.0, row_y), 4.5, LIVE);
                ui.painter().text(pos2(x + 15.0, row_y), Align2::LEFT_CENTER, "LIVE", bold(13.5), fg);
                x += 56.0;
                if st.rewinds && !narrow {
                    let lr = Rect::from_min_size(pos2(x, row_y - 15.0), vec2(96.0, 30.0));
                    if pill(ui, lr, "From start", false, pal).on_hover_text("Watch this stream from its beginning").clicked() {
                        acts.push(Act::FromStart);
                    }
                    x += 106.0;
                }
            }
        }
        let status_at = x;

        // right side, right to left
        let mut rx = r.right() - 22.0 - inset;
        if icon_button(ui, b(rx), if self.fullscreen { icon::EXIT_FULLSCREEN } else { icon::FULLSCREEN }, 16.0, pal, "Full screen (f)").clicked() {
            let on = !self.fullscreen;
            if !matches!(self.page, Page::Watch) {
                acts.push(Act::Go(Page::Watch));
            }
            self.set_fullscreen(on);
        }
        rx -= 40.0;
        if self.chat.is_some() {
            if icon_button(ui, b(rx), icon::CHAT, 16.0, pal, if self.settings.chat_open { "Hide chat (c)" } else { "Show chat (c)" }).clicked() {
                self.settings.chat_open = !self.settings.chat_open;
                self.settings_dirty = true;
            }
            rx -= 40.0;
        }
        if !self.fullscreen {
            if icon_button(ui, b(rx), icon::THEATER, 16.0, pal, if self.settings.theater { "Default view (t)" } else { "Theater mode (t)" }).clicked() {
                self.settings.theater = !self.settings.theater;
                self.settings_dirty = true;
            }
            rx -= 40.0;
            if icon_button(ui, b(rx), icon::MINI, 16.0, pal, "Mini player (i)").clicked() {
                self.settings.miniplayer = true;
                acts.push(Act::Back);
            }
            rx -= 40.0;
            let on = self.popout.is_some();
            if icon_button(ui, b(rx), icon::POPOUT, 16.0, pal, if on { "Bring the video back (p)" } else { "Pop out: a window that stays on top (p)" }).clicked() {
                acts.push(if on { Act::PopIn } else { Act::PopOut });
            }
            rx -= 40.0;
        }
        if !narrow {
            if icon_button(ui, b(rx), icon::CAMERA, 16.0, pal, "Screenshot").clicked() {
                self.screenshot();
            }
            rx -= 40.0;
            let cr = b(rx);
            let on = self.settings.compressor;
            if icon_button(ui, cr, icon::EQUALIZER, 16.0, pal, if on { "Audio compressor: on (FrankerFaceZ)" } else { "Audio compressor: evens out loud and quiet (FrankerFaceZ)" }).clicked() {
                self.settings.compressor = !on;
                self.settings_dirty = true;
                if let Some(pl) = &self.player {
                    pl.compressor(!on);
                }
            }
            if on {
                ui.painter().hline(cr.center().x - 9.0..=cr.center().x + 9.0, cr.bottom() - 5.0, Stroke::new(2.5, p.accent));
            }
            rx -= 40.0;
            if st.live {
                let sr = b(rx);
                let tip = if self.settings.block_ads { format!("Ad breaks blocked: {} now, {} in all", self.status.breaks, self.settings.ads_blocked) } else { "Ads aren't blocked. Settings, Ads and hiding".into() };
                if icon_button(ui, sr, icon::SHIELD, 16.0, pal, &tip).clicked() {
                    self.settings_section = crate::views::ADS;
                    acts.push(Act::Go(Page::Settings));
                }
                if self.status.breaks > 0 {
                    let c = sr.center() + vec2(9.0, -9.0);
                    ui.painter().circle_filled(c, 7.5, p.accent);
                    ui.painter().text(c, Align2::CENTER_CENTER, self.status.breaks.to_string(), bold(10.5), Color32::WHITE);
                }
                rx -= 40.0;
            }
        }
        // quality: what there is for this stream (a file is as it was saved)
        let qr = Rect::from_center_size(pos2(rx - 10.0, row_y), vec2(66.0, 32.0));
        let mut end = if st.file { rx + 19.0 } else { qr.left() };
        if !st.file {
            let playing = if st.playing.is_empty() { quality_label(self.settings.quality) } else { st.playing.clone() };
            let qresp = text_button(ui, qr, "quality", &playing, pal, fg, "Quality");
            let mut new_q = None;
            egui::Popup::menu(&qresp).show(|ui| {
                ui.set_min_width(170.0);
                if ui.selectable_label(self.settings.quality == 0, "Best").clicked() {
                    new_q = Some(0);
                }
                for (name, height) in &st.qualities {
                    let label = if *height == crate::hls::AUDIO { format!("{}  Audio only", icon::AUDIO) } else { name.clone() };
                    if ui.selectable_label(self.settings.quality == *height, label).clicked() {
                        new_q = Some(*height);
                    }
                }
            });
            if let Some(q) = new_q.filter(|q| *q != self.settings.quality) {
                self.settings.quality = q;
                self.settings_dirty = true;
                acts.push(Act::Reload);
            }
        }
        if !st.edge() {
            let sr = Rect::from_center_size(pos2(end - 28.0, row_y), vec2(50.0, 32.0));
            let sresp = text_button(ui, sr, "speed", &format!("{}×", trim_num(st.speed)), pal, fg, "Speed (< and >)");
            egui::Popup::menu(&sresp).show(|ui| {
                ui.set_min_width(110.0);
                for s in crate::app::SPEEDS {
                    if ui.selectable_label((st.speed - s).abs() < 0.001, format!("{}×", trim_num(s))).clicked() {
                        self.set_speed(s);
                    }
                }
            });
            end = sr.left();
        }
        let g = bidi::galley(ui.painter(), &status, font(13.5), fg, (end - 8.0 - status_at).max(1.0), 1);
        if end - 8.0 - status_at > 30.0 {
            ui.painter().galley(pos2(bidi::draw_x(&g, status_at, status_at + g.size().x), row_y - g.size().y / 2.0), g, fg);
        }
    }

    // ------------------------------------------------------------------ under the player

    fn info(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        let latency = self.latency();
        let Some(n) = &mut self.now else { return };
        let data = std::mem::take(&mut n.channel);
        let (user, title, game, slug, tags, url) = (n.user.clone(), n.title.clone(), n.game.clone(), n.game_slug.clone(), n.tags.clone(), n.url());
        let (live, behind, started, viewers) = (n.live, n.behind(), n.started, n.viewers);
        let (video, clip) = (n.video.clone(), n.clip.clone());
        let chapters = n.chapters.clone();
        let file = n.file().map(std::path::PathBuf::from);
        let uptime = n.uptime();
        // a live stream: the recording of it so far
        let so_far = n.live_vod.clone().filter(|_| live).map(|id| tw::Video { id, user: user.clone(), title: title.clone(), secs: uptime, recording: true, ..Default::default() });
        let save = video.clone().or(so_far).map(Item::Video).or(clip.clone().map(Item::Clip));

        let w = ui.available_width();
        let (r, _) = ui.allocate_exact_size(vec2(w, 60.0), Sense::hover());
        let ar = Rect::from_min_size(r.min + vec2(5.0, 4.0), vec2(52.0, 52.0));
        self.avatar(ui, ar, &user);
        if live {
            ui.painter().circle_stroke(ar.center(), 28.5, Stroke::new(2.5, LIVE));
        }
        if ui.interact(ar, Id::new("info-av"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !user.login.is_empty() {
            acts.push(Act::Channel(user.login.clone()));
        }
        // buttons at the right: follow, copy link, open in the browser
        let mut rx = r.right();
        if let Some(f) = &file {
            let br = Rect::from_center_size(pos2(rx - 19.0, r.center().y), vec2(36.0, 36.0));
            if icon_button(ui, br, icon::FOLDER, 15.0, p, "Show in folder").clicked() {
                crate::tools::show_in_folder(f);
            }
            rx -= 40.0;
        }
        for (ic, tip) in [(icon::GLOBE, "Open in your browser"), (icon::LINK, "Copy link")] {
            if file.is_some() {
                break;
            }
            let br = Rect::from_center_size(pos2(rx - 19.0, r.center().y), vec2(36.0, 36.0));
            if icon_button(ui, br, ic, 15.0, p, tip).clicked() {
                acts.push(if ic == icon::LINK { Act::Copy(url.clone(), "Link copied") } else { Act::Browser(url.clone()) });
            }
            rx -= 40.0;
        }
        if let Some(item) = save {
            let br = Rect::from_center_size(pos2(rx - 19.0, r.center().y), vec2(36.0, 36.0));
            if icon_button(ui, br, icon::DOWNLOAD, 15.0, p, if live { "Download the broadcast so far" } else { "Download" }).clicked() {
                acts.push(Act::Download(item));
            }
            rx -= 40.0;
        }
        let fr = Rect::from_center_size(pos2(rx - 62.0, r.center().y), vec2(112.0, 36.0));
        if !user.login.is_empty() {
            self.follow_button(ui, fr, &user, false, acts);
        }
        let x = ar.right() + 14.0;
        let nr = line_at(ui, pos2(x, r.top() + 6.0), &user.name, bold(18.0), p.text, fr.left() - x - 12.0);
        if ui.interact(nr, Id::new("info-name"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !user.login.is_empty() {
            acts.push(Act::Channel(user.login.clone()));
        }
        let mut facts = vec![];
        if live {
            if !self.settings.hide_viewers {
                facts.push(tw::viewers(viewers));
            }
            if self.settings.stats && started > 0 {
                facts.push(format!("live for {}", clock(uptime)));
                if let Some(l) = latency {
                    facts.push(format!("about {l:.0} s behind the broadcast"));
                }
            }
            if behind {
                facts.push("rewound".into());
            }
        } else if let Some(v) = &video {
            facts.push(format!("{} views", short(v.views)));
            facts.push(ago(v.created));
        } else if let Some(c) = &clip {
            facts.push(format!("{} views", short(c.views)));
            facts.push(ago(c.created));
            facts.push(format!("clipped by {}", bidi::isolate(&c.curator)));
        } else if file.is_some() {
            facts.push("Downloaded".into());
        }
        line_at(ui, pos2(x, r.top() + 33.0), &facts.join("  •  "), font(13.5), p.dim, fr.left() - x - 12.0);

        ui.add_space(4.0);
        bidi_label(ui, &title, bold(17.0), p.text, w, 4);
        ui.horizontal_wrapped(|ui| {
            if !game.is_empty() {
                let resp = ui.add(egui::Label::new(egui::RichText::new(&game).font(bold(14.0)).color(p.link)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                if resp.clicked() && !slug.is_empty() {
                    acts.push(Act::Category(slug.clone()));
                }
            }
            for t in &tags {
                let g = bidi::galley(ui.painter(), t, font(12.5), p.dim, f32::INFINITY, 1);
                let (tr, resp) = ui.allocate_exact_size(g.size() + vec2(18.0, 7.0), Sense::click());
                let h = crate::views::hover_fade(ui, resp.id, resp.hovered());
                ui.painter().rect_filled(tr, tr.height() / 2.0, crate::views::lerp_color(p.surface, p.line, h));
                ui.painter().galley(pos2(bidi::draw_x(&g, tr.left() + 9.0, tr.right() - 9.0), tr.top() + 3.5), g, p.dim);
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Live channels with this tag").clicked() {
                    acts.push(Act::Tag(t.clone()));
                }
            }
            if let Some((id, at)) = clip.as_ref().and_then(|c| c.vod.clone()) {
                if ui.button(format!("{}  Watch the whole broadcast", icon::PLAY)).clicked() {
                    acts.push(Act::Open(tw::Link::Video(id, at)));
                }
            }
        });
        if !chapters.is_empty() {
            ui.add_space(10.0);
            ui.label(egui::RichText::new("Chapters").font(bold(15.0)).color(p.text));
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                for c in &chapters {
                    if ui.button(bidi::wt(ui, format!("{}   {}", clock(c.start), bidi::isolate(&c.name)))).on_hover_text(format!("{} long", clock(c.secs))).clicked() {
                        acts.push(Act::Seek(c.start));
                    }
                }
            });
        }
        ui.add_space(16.0);
        if let Some(c) = &data.data {
            ui.painter().hline(r.x_range(), ui.cursor().top(), Stroke::new(1.0, p.line));
            ui.add_space(14.0);
            bidi::label(ui, egui::RichText::new(format!("About {}", c.user.name)).font(bold(18.0)).color(p.text));
            ui.label(egui::RichText::new(format!("{} followers", short(c.followers))).color(p.dim));
            ui.add_space(4.0);
            self.about(ui, c, acts);
            if !c.videos.is_empty() {
                ui.add_space(10.0);
                ui.label(egui::RichText::new("Recent broadcasts").font(bold(18.0)).color(p.text));
                ui.add_space(6.0);
                let cols = ((w + 20.0) / 280.0).floor().max(1.0) as usize;
                let cw = (w - 20.0 * (cols as f32 - 1.0)) / cols as f32;
                for row in c.videos.chunks(cols).take(2) {
                    let (rr, _) = ui.allocate_exact_size(vec2(w, cw * 9.0 / 16.0 + 92.0), Sense::hover());
                    if ui.is_rect_visible(rr) {
                        for (i, v) in row.iter().enumerate() {
                            self.video_card(ui, Rect::from_min_size(rr.min + vec2(i as f32 * (cw + 20.0), 0.0), vec2(cw, rr.height())), v, acts);
                        }
                    }
                }
            }
        }
        ui.add_space(20.0);
        if let Some(n) = &mut self.now {
            n.channel = data;
        }
    }

    // ------------------------------------------------------------------ chat

    fn chat_panel(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let Some(mut c) = self.chat.take() else { return };
        let p = if self.fullscreen { theme::pal(true) } else { self.pal };
        ui.painter().rect_filled(r, 0.0, if p.dark { theme::hex(0x15131a) } else { theme::hex(0xfbfbfc) });
        let left = self.settings.chat_left;
        let edge = if left { r.right() } else { r.left() };
        ui.painter().vline(edge, r.y_range(), Stroke::new(1.0, p.line));

        // its inner edge is dragged to make it wider
        let grip = Rect::from_center_size(pos2(edge, r.center().y), vec2(8.0, r.height()));
        let g = ui.interact(grip, Id::new("chat-grip"), Sense::drag());
        if g.hovered() || g.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            ui.painter().vline(edge, r.y_range(), Stroke::new(2.0, p.accent));
        }
        if let Some(pp) = g.interact_pointer_pos().filter(|_| g.dragged()) {
            let w = if left { pp.x - r.left() } else { r.right() - pp.x };
            self.settings.chat_width = w.round().clamp(260.0, 700.0);
            self.settings_dirty = true;
        }

        // heading
        let head = Rect::from_min_size(r.min, vec2(r.width(), 40.0));
        ui.painter().text(head.left_center() + vec2(14.0, 0.0), Align2::LEFT_CENTER, if c.is_replay() { "Chat replay" } else { "Chat" }, bold(14.5), p.text);
        if c.is_live() && !c.connected {
            spinner(ui, pos2(head.left() + 72.0, head.center().y), p);
        }
        if icon_button(ui, Rect::from_center_size(pos2(head.right() - 22.0, head.center().y), vec2(32.0, 32.0)), icon::CLOSE, 11.0, p, "Hide chat (c)").clicked() {
            self.settings.chat_open = false;
            self.settings_dirty = true;
        }
        ui.painter().hline(r.x_range(), head.bottom(), Stroke::new(1.0, p.line));

        // what can be typed, from the bottom up
        let bottom = if c.is_live() { self.chat_input(ui, r, &mut c, p, acts) } else { r.bottom() };
        let list = Rect::from_min_max(pos2(r.left() + 1.0, head.bottom() + 1.0), pos2(r.right(), bottom));
        self.chat_list(ui, list, &mut c, p, acts);
        self.user_card(ui, list, &mut c, p, acts);
        self.chat = Some(c);
    }

    fn chat_list(&mut self, ui: &mut Ui, r: Rect, c: &mut Chat, p: theme::Pal, acts: &mut Vec<Act>) {
        let resp = ui.interact(r, Id::new("chat-list"), Sense::click());
        // (nothing of it is under the pointer while a popup is)
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|pos| r.contains(*pos) && ui.ctx().layer_id_at(*pos).is_none_or(|l| l == ui.layer_id() || l.order == egui::Order::Background));
        let wheel = if pointer.is_some() { ui.input(|i| i.smooth_scroll_delta.y) } else { 0.0 };
        let hit = c.draw_list(ui, r, &self.settings, &p, &self.globals, &mut self.sprites, pointer, wheel);
        if hit.link.is_some() || hit.name.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        // right click: what can be done with the message
        let target = Id::new("chat-target");
        if resp.secondary_clicked() {
            let what = hit.over.map(|o| (o.0, hit.link.clone()));
            ui.data_mut(|d| d.insert_temp(target, what));
        }
        let said = |c: &Chat, seq: u64| c.lines.iter().find(|l| l.seq == seq).map(|l| l.msg.clone());
        let signed_in = crate::auth::signed_in();
        resp.context_menu(|ui| {
            ui.set_min_width(190.0);
            let what: Option<(u64, Option<String>)> = ui.data(|d| d.get_temp(target)).flatten();
            let Some((m, link)) = what.and_then(|(seq, l)| Some((said(c, seq)?, l))) else {
                ui.close();
                return;
            };
            if let Some(l) = link {
                if ui.button(format!("{}   Copy link", icon::LINK)).clicked() {
                    acts.push(Act::Copy(l, "Link copied"));
                }
            }
            if ui.button(format!("{}   Copy message", icon::COPY)).clicked() {
                acts.push(Act::Copy(if m.text.is_empty() { m.system.clone() } else { m.text.clone() }, "Message copied"));
            }
            if m.login.is_empty() {
                return;
            }
            if c.is_live() && signed_in && !m.id.is_empty() && ui.button(format!("{}   Reply", icon::REPLY)).clicked() {
                c.reply = Some((m.id.clone(), m.name.clone()));
            }
            if ui.button(bidi::wt(ui, format!("{}   About {}", icon::PEOPLE, m.name))).clicked() {
                c.card = Some((m.login.clone(), m.name.clone()));
            }
            if ui.button(bidi::wt(ui, format!("{}   Ignore {}", icon::HIDE, m.name))).clicked() {
                acts.push(Act::Ignore(m.login.clone(), m.name.clone()));
            }
        });
        if resp.clicked() {
            if let Some(l) = &hit.link {
                open_link(l, acts);
            } else if let Some(n) = hit.name.clone() {
                c.card = Some(n);
                c.card_info = None;
            }
        }
        // over a message: answer it, copy it
        if let Some((seq, rr)) = hit.over {
            if let Some(m) = said(c, seq).filter(|m| !m.login.is_empty()) {
                let mut x = r.right() - 18.0;
                let y = rr.top().max(r.top()) + 14.0;
                let can_reply = c.is_live() && signed_in && !m.id.is_empty();
                let n = if can_reply { 2.0 } else { 1.0 };
                let back = Rect::from_min_max(pos2(x - 14.0 - 28.0 * (n - 1.0), y - 14.0), pos2(x + 14.0, y + 14.0));
                ui.painter().with_clip_rect(r).rect(back, 8.0, p.surface, Stroke::new(1.0, p.line), StrokeKind::Inside);
                let b = |x: f32| Rect::from_center_size(pos2(x, y), vec2(26.0, 26.0));
                if icon_button(ui, b(x), icon::COPY, 12.0, p, "").clicked() {
                    acts.push(Act::Copy(m.text.clone(), "Message copied"));
                }
                x -= 28.0;
                if can_reply && icon_button(ui, b(x), icon::REPLY, 12.0, p, "").clicked() {
                    c.reply = Some((m.id.clone(), m.name.clone()));
                    ui.data_mut(|d| d.insert_temp(Id::new("chat-focus"), true));
                }
            }
        }
        if let (Some((text, pic)), Some(pos)) = (hit.tip, pointer) {
            let up = pos.y > r.center().y;
            let area = egui::Area::new(Id::new("chat-tip")).order(egui::Order::Tooltip).interactable(false);
            let area = area.pivot(if up { Align2::CENTER_BOTTOM } else { Align2::CENTER_TOP }).fixed_pos(pos + vec2(0.0, if up { -12.0 } else { 22.0 }));
            area.constrain(true).show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(300.0);
                    ui.vertical_centered(|ui| {
                        if let Some(url) = pic {
                            self.emote(ui, &url, 56.0, true);
                        }
                        bidi::label(ui, egui::RichText::new(text).font(font(13.0)));
                    });
                });
            });
        }
        // scrolled up: back down to what's new
        if c.hold.is_some() {
            let label = if c.unread > 0 { format!("{}  {} new", icon::DOWN, short(c.unread as u64)) } else { format!("{}  Newest", icon::DOWN) };
            let w = text_w(ui, &label, bold(14.0)) + 30.0;
            let a = appear(ui, Id::new("chat-down"), 0.18);
            let pr = Rect::from_center_size(pos2(r.center().x, r.bottom() - 26.0 + 14.0 * (1.0 - a)), vec2(w, 32.0));
            let presp = ui.interact(pr, Id::new("chat-down-btn"), Sense::click());
            let h = hover_fade(ui, presp.id, presp.hovered());
            ui.painter().rect_filled(pr, 16.0, lerp_color(p.accent, Color32::WHITE, 0.14 * h).gamma_multiply(a));
            ui.painter().text(pr.center(), Align2::CENTER_CENTER, label, bold(14.0), Color32::WHITE.gamma_multiply(a));
            if presp.clicked() {
                c.hold = None;
                c.unread = 0;
            }
        }
        if c.lines.is_empty() && c.connected {
            let t = if c.is_replay() { "What was said shows here as it plays" } else { "Connected. Quiet so far" };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, t, font(13.5), p.dim);
        }
    }

    /// An emote as a picture `h` points high.
    fn emote(&mut self, ui: &mut Ui, url: &str, h: f32, moving: bool) {
        let ppp = ui.ctx().pixels_per_point();
        let w = self.sprites.size(url, (h * ppp).round() as u32).map_or(h, |s| s.x / ppp);
        let (r, _) = ui.allocate_exact_size(vec2(w.min(260.0), h), Sense::hover());
        let t = ui.input(|i| i.time);
        chat::draw_emote(ui.painter(), r, &[layer(url)], &mut self.sprites, ppp, moving, t, 1.0);
    }

    /// The box for writing, with what goes with it. Returns where it starts.
    fn chat_input(&mut self, ui: &mut Ui, r: Rect, c: &mut Chat, p: theme::Pal, acts: &mut Vec<Act>) -> f32 {
        let inner = r.shrink2(vec2(10.0, 0.0));
        if !crate::auth::signed_in() {
            let top = r.bottom() - 54.0;
            ui.painter().hline(r.x_range(), top, Stroke::new(1.0, p.line));
            let br = Rect::from_min_max(pos2(inner.left(), top + 10.0), pos2(inner.right(), r.bottom() - 10.0));
            if self.signing_in {
                spinner(ui, br.center(), p);
            } else if pill(ui, br, "Sign in with Firefox to chat", false, p).on_hover_text("Uses the Twitch session in Firefox, if you're signed in there").clicked() {
                acts.push(Act::SignIn("firefox"));
            }
            return top;
        }
        // the box grows with what's in it, up to a few lines
        let grown = Id::new("chat-box-h");
        let text_h: f32 = ui.data(|d| d.get_temp(grown)).unwrap_or(20.0);
        let box_h = (text_h + 18.0).clamp(38.0, 116.0);
        let bx = Rect::from_min_max(pos2(inner.left(), r.bottom() - 10.0 - box_h), pos2(inner.right() - 40.0, r.bottom() - 10.0));
        let mut top = bx.top() - 10.0;

        // the rules in force, and who's being answered
        let mut rules: Vec<String> = c
            .rules
            .iter()
            .map(|(k, v)| match k.as_str() {
                "slow" => format!("Slow mode, {v} s"),
                "followers-only" if *v > 0 => format!("Followers of {v} min"),
                "followers-only" => "Followers only".into(),
                "subs-only" => "Subscribers only".into(),
                "emote-only" => "Emotes only".into(),
                _ => "Unique messages".into(),
            })
            .collect();
        rules.sort();
        if !rules.is_empty() {
            top -= 18.0;
            line_at(ui, pos2(inner.left() + 2.0, top + 6.0), &rules.join("  •  "), font(12.5), p.dim, inner.width());
        }
        if let Some((_, who)) = c.reply.clone() {
            top -= 24.0;
            line_at(ui, pos2(inner.left() + 2.0, top + 8.0), &format!("↪ Replying to {who}"), font(13.0), p.text, inner.width() - 30.0);
            if icon_button(ui, Rect::from_center_size(pos2(inner.right() - 12.0, top + 17.0), vec2(24.0, 24.0)), icon::CLOSE, 9.0, p, "").clicked() {
                c.reply = None;
            }
        }
        ui.painter().hline(r.x_range(), top, Stroke::new(1.0, p.line));

        // (one line sits in the middle)
        let margin = ((box_h - text_h) / 2.0).max(8.0);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(bx.min + vec2(10.0, margin), bx.max - vec2(34.0, margin))).id_salt("chat-box"));
        crate::views::bare_field(&mut child);
        child.set_clip_rect(bx);
        let id = child.make_persistent_id(("bidi_edit", "chat"));
        if ui.data_mut(|d| d.remove_temp::<bool>(Id::new("chat-focus"))).is_some() {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let focused = ui.memory(|m| m.has_focus(id));
        ui.painter().rect(bx, 10.0, p.field, Stroke::new(1.0, if focused { p.accent } else { p.line }), StrokeKind::Inside);

        // the ":" menu
        let offers = {
            let (_, w) = c.last_word();
            if focused && self.settings.completion && w.starts_with(':') && w.chars().count() >= 3 { c.find(&w[1..], 8) } else { vec![] }
        };
        c.pick = c.pick.min(offers.len().saturating_sub(1));
        let mut take: Option<String> = None;
        let mut moved = false;
        if focused {
            let key = |m: egui::Modifiers, k: Key| ui.input_mut(|i| i.consume_key(m, k));
            let none = egui::Modifiers::NONE;
            let back = key(egui::Modifiers::SHIFT, Key::Tab);
            let tab = back || key(none, Key::Tab);
            let enter = key(none, Key::Enter);
            if !offers.is_empty() {
                if tab || enter {
                    take = Some(offers[c.pick].name.clone());
                } else if key(none, Key::ArrowDown) {
                    c.pick = (c.pick + 1) % offers.len();
                } else if key(none, Key::ArrowUp) {
                    c.pick = (c.pick + offers.len() - 1) % offers.len();
                }
            } else if tab && self.settings.completion {
                complete(c, back);
                moved = true;
            } else if enter {
                acts.push(Act::Send);
            } else if c.input.is_empty() || c.sent_at.is_some() {
                // what you sent before
                let n = c.sent.len();
                let at = if key(none, Key::ArrowUp) && n > 0 {
                    Some(c.sent_at.unwrap_or(n).saturating_sub(1))
                } else if c.sent_at.is_some() && key(none, Key::ArrowDown) {
                    c.sent_at.map(|i| i + 1)
                } else {
                    None
                };
                if let Some(at) = at {
                    c.input = c.sent.get(at).cloned().unwrap_or_default();
                    c.sent_at = (at < n).then_some(at);
                    moved = true;
                }
            }
        }
        if !offers.is_empty() {
            let h = offers.len() as f32 * 34.0 + 12.0;
            let mr = Rect::from_min_max(pos2(inner.left(), bx.top() - 8.0 - h), pos2(inner.right(), bx.top() - 8.0));
            egui::Area::new(Id::new("chat-menu")).order(egui::Order::Foreground).fixed_pos(mr.min).show(ui.ctx(), |ui| {
                let (mr, _) = ui.allocate_exact_size(mr.size(), Sense::hover());
                ui.painter().rect(mr, 10.0, p.surface2, Stroke::new(1.0, p.line), StrokeKind::Inside);
                for (i, o) in offers.iter().enumerate() {
                    let rr = Rect::from_min_size(mr.min + vec2(6.0, 6.0 + i as f32 * 34.0), vec2(mr.width() - 12.0, 34.0));
                    let resp = ui.interact(rr, Id::new(("offer", i)), Sense::click());
                    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                        c.pick = i;
                    }
                    if i == c.pick {
                        ui.painter().rect_filled(rr, 7.0, p.line);
                    }
                    self.emote_in(ui, Rect::from_center_size(pos2(rr.left() + 26.0, rr.center().y), vec2(44.0, 28.0)), &o.url, true);
                    line_at(ui, pos2(rr.left() + 56.0, rr.center().y - 10.0), &o.name, bold(14.0), p.text, rr.width() - 150.0);
                    ui.painter().text(rr.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, o.from, font(12.0), p.dim);
                    // (a press, not a click: the box would lose the keyboard)
                    if resp.is_pointer_button_down_on() {
                        take = Some(o.name.clone());
                    }
                }
            });
        }
        if let Some(name) = take {
            put_word(c, &name);
            moved = true;
        }

        let before = c.input.clone();
        let mut out = None;
        egui::ScrollArea::vertical().id_salt("chat-box-scroll").min_scrolled_height(0.0).auto_shrink([false, false]).stick_to_bottom(true).show(&mut child, |ui| {
            out = Some(bidi::text_edit(ui, &mut c.input, font(14.5), true, "chat", |t| {
                t.id(id).hint_text("Send a message").frame(egui::Frame::NONE).desired_width(f32::INFINITY).desired_rows(1).margin(egui::Margin::ZERO).lock_focus(true).char_limit(500)
            }));
        });
        if c.input != before {
            c.input = c.input.replace(['\r', '\n'], " ");
            c.sent_at = None;
            c.pick = 0;
            c.tab = None;
        }
        if let Some(te) = out {
            let h = te.rect.height();
            if (h - text_h).abs() > 0.5 {
                ui.data_mut(|d| d.insert_temp(grown, h));
                ui.ctx().request_repaint();
            }
        }
        if moved {
            if let Some(mut s) = egui::TextEdit::load_state(ui.ctx(), id) {
                s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(c.input.chars().count()))));
                s.store(ui.ctx(), id);
            }
            ui.memory_mut(|m| m.request_focus(id));
            ui.ctx().request_repaint();
        }

        let er = Rect::from_center_size(pos2(bx.right() - 19.0, bx.bottom() - 19.0), vec2(30.0, 30.0));
        let toggled = icon_button(ui, er, icon::EMOJI, 16.0, p, "Emotes").clicked();
        if toggled {
            c.picker = !c.picker;
            c.picker_q.clear();
        }
        let sr = Rect::from_center_size(pos2(inner.right() - 16.0, bx.bottom() - 19.0), vec2(34.0, 34.0));
        let ready = !c.input.trim().is_empty();
        if ready {
            ui.painter().circle_filled(sr.center(), 16.0, p.accent);
        }
        let sresp = ui.interact(sr, Id::new("chat-send"), Sense::click());
        ui.painter().text(sr.center(), Align2::CENTER_CENTER, icon::SEND, icon_font(15.0), if ready { Color32::WHITE } else { p.dim });
        if sresp.clicked() && ready {
            acts.push(Act::Send);
        }
        if c.picker {
            let pr = Rect::from_min_max(pos2(inner.left(), (top - 8.0 - 430.0).max(r.top() + 48.0)), pos2(inner.right(), top - 8.0));
            self.emote_picker(ui, pr, c, p, id, toggled);
        }
        top
    }

    /// An emote drawn inside `r`, as large as fits.
    fn emote_in(&mut self, ui: &Ui, r: Rect, url: &str, moving: bool) {
        let ppp = ui.ctx().pixels_per_point();
        let mut h = r.height();
        if let Some(s) = self.sprites.size(url, (h * ppp).round() as u32) {
            h *= (r.width() / (s.x / ppp)).min(1.0);
        }
        let t = ui.input(|i| i.time);
        chat::draw_emote(ui.painter(), Rect::from_center_size(r.center(), vec2(r.width(), h)), &[layer(url)], &mut self.sprites, ppp, moving, t, 1.0);
    }

    fn emote_picker(&mut self, ui: &mut Ui, r: Rect, c: &mut Chat, p: theme::Pal, input: Id, just_opened: bool) {
        let groups = c.groups();
        let found = if c.picker_q.trim().is_empty() { None } else { Some(vec![("Found".to_string(), c.find(c.picker_q.trim(), 300))]) };
        let groups: &chat::Offers = found.as_ref().unwrap_or(&groups);
        let mut chosen = None;
        let a = appear(ui, Id::new("picker-in"), 0.16);
        egui::Area::new(Id::new("picker")).order(egui::Order::Foreground).fixed_pos(r.min + vec2(0.0, 10.0 * (1.0 - a))).show(ui.ctx(), |ui| {
            ui.multiply_opacity(a);
            let (r, _) = ui.allocate_exact_size(r.size(), Sense::click());
            ui.painter().rect(r, 12.0, p.surface2, Stroke::new(1.0, p.line), StrokeKind::Inside);
            let sr = Rect::from_min_size(r.min + vec2(10.0, 10.0), vec2(r.width() - 20.0, 34.0));
            ui.painter().rect(sr, 8.0, p.field, Stroke::new(1.0, p.line), StrokeKind::Inside);
            let mut s = ui.new_child(egui::UiBuilder::new().max_rect(sr.shrink2(vec2(10.0, 5.0))).id_salt("picker-q"));
            crate::views::bare_field(&mut s);
            let te = bidi::text_edit(&mut s, &mut c.picker_q, font(14.5), false, "picker-q", |t| t.hint_text("Search emotes").frame(egui::Frame::NONE).desired_width(f32::INFINITY));
            if just_opened {
                te.request_focus();
            }
            let body = Rect::from_min_max(pos2(r.left() + 10.0, sr.bottom() + 8.0), r.max - vec2(4.0, 8.0));
            let mut b = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt("picker-list"));
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(&mut b, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let cols = ((body.width() - 12.0) / 42.0).floor().max(1.0) as usize;
                let cell = (body.width() - 12.0) / cols as f32;
                if groups.iter().all(|g| g.1.is_empty()) {
                    ui.add_space(30.0);
                    ui.vertical_centered(|ui| ui.label(egui::RichText::new("No emotes by that name").color(p.dim)));
                }
                for (title, list) in groups {
                    if list.is_empty() {
                        continue;
                    }
                    let (tr, _) = ui.allocate_exact_size(vec2(body.width() - 12.0, 26.0), Sense::hover());
                    line_at(ui, pos2(tr.left() + 2.0, tr.top() + 4.0), title, bold(12.5), p.dim, tr.width());
                    for row in list.chunks(cols) {
                        let (rr, _) = ui.allocate_exact_size(vec2(body.width() - 12.0, 40.0), Sense::hover());
                        if !ui.is_rect_visible(rr) {
                            continue;
                        }
                        for (i, o) in row.iter().enumerate() {
                            let er = Rect::from_min_size(rr.min + vec2(i as f32 * cell, 0.0), vec2(cell, 40.0));
                            let resp = ui.interact(er, Id::new(("em", title, &o.name)), Sense::click());
                            if resp.hovered() {
                                ui.painter().rect_filled(er, 7.0, p.line);
                            }
                            let moving = match self.settings.animate {
                                Animate::Always => true,
                                Animate::Hover => resp.hovered(),
                                Animate::Never => false,
                            };
                            self.emote_in(ui, er.shrink(4.0), &o.url, moving);
                            if resp.on_hover_text(format!("{}\n{}", o.name, o.from)).clicked() {
                                chosen = Some(o.name.clone());
                            }
                        }
                    }
                    ui.add_space(8.0);
                }
            });
            // a press anywhere else closes it
            let away = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !r.expand2(vec2(0.0, 60.0)).contains(p)));
            if (away && !just_opened) || ui.input(|i| i.key_pressed(Key::Escape)) {
                c.picker = false;
            }
        });
        if let Some(name) = chosen {
            if !c.input.is_empty() && !c.input.ends_with(' ') {
                c.input.push(' ');
            }
            c.input.push_str(&name);
            c.input.push(' ');
            // several can be picked: it stays open, and typing goes on in the box after
            if let Some(mut s) = egui::TextEdit::load_state(ui.ctx(), input) {
                s.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(c.input.chars().count()))));
                s.store(ui.ctx(), input);
            }
            if !ui.input(|i| i.modifiers.shift) {
                c.picker = false;
                ui.memory_mut(|m| m.request_focus(input));
            }
        }
    }

    /// Someone in chat: who they are, and what they said lately.
    fn user_card(&mut self, ui: &mut Ui, r: Rect, c: &mut Chat, p: theme::Pal, acts: &mut Vec<Act>) {
        let Some((login, name)) = c.card.clone() else { return };
        // (asked for once)
        if c.card_info.as_ref().is_none_or(|u| u.login != login) {
            c.card_info = Some(tw::User { login: login.clone(), name: name.clone(), ..Default::default() });
            let l = login.clone();
            let fallback = c.card_info.clone().unwrap_or_default();
            c.card_since = None;
            spawn(&self.tx, &self.wake, move || match tw::person(&l) {
                Ok((u, joined, followers)) => Msg::Card(u, Some((joined, followers))),
                Err(_) => Msg::Card(fallback, None),
            });
        }
        let user = c.card_info.clone().unwrap_or_default();
        let said: Vec<String> = c.lines.iter().rev().filter(|l| l.msg.login == login && !l.msg.text.is_empty()).take(6).map(|l| l.msg.text.clone()).collect();
        let a = appear(ui, Id::new("card-in").with(&login), 0.16);
        let w = r.width() - 20.0;
        let mut close = false;
        let area = egui::Area::new(Id::new("user-card")).order(egui::Order::Foreground).fixed_pos(r.min + vec2(10.0, 10.0 - 8.0 * (1.0 - a)));
        let shown = area.show(ui.ctx(), |ui| {
            ui.multiply_opacity(a);
            egui::Frame::new().fill(p.surface2).stroke(Stroke::new(1.0, p.line)).corner_radius(12).inner_margin(12).show(ui, |ui| {
                ui.set_width(w - 26.0);
                let (hr, _) = ui.allocate_exact_size(vec2(w - 26.0, 46.0), Sense::hover());
                self.avatar(ui, Rect::from_min_size(hr.min, vec2(46.0, 46.0)), &user);
                line_at(ui, hr.min + vec2(58.0, 3.0), if user.name.is_empty() { &name } else { &user.name }, bold(16.0), p.text, hr.width() - 90.0);
                let mut about = format!("twitch.tv/{login}");
                if let Some((joined, followers)) = c.card_since {
                    if let Some(d) = chrono::DateTime::from_timestamp(joined, 0).filter(|_| joined > 0) {
                        about = format!("Joined {}  •  {}", d.format("%b %Y"), if followers == 1 { "1 follower".into() } else { format!("{} followers", short(followers)) });
                    }
                }
                line_at(ui, hr.min + vec2(58.0, 25.0), &about, font(12.5), p.dim, hr.width() - 90.0);
                if icon_button(ui, Rect::from_center_size(pos2(hr.right() - 12.0, hr.top() + 12.0), vec2(26.0, 26.0)), icon::CLOSE, 10.0, p, "").clicked() {
                    close = true;
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Channel").clicked() {
                        acts.push(Act::Channel(login.clone()));
                        close = true;
                    }
                    if c.is_live() && crate::auth::signed_in() && ui.button("Mention").clicked() {
                        c.input = format!("{}@{login} ", c.input);
                        ui.data_mut(|d| d.insert_temp(Id::new("chat-focus"), true));
                        close = true;
                    }
                    if ui.button("Ignore").on_hover_text("Their messages don't show. Undo it in Settings, Chat").clicked() {
                        acts.push(Act::Ignore(login.clone(), if user.name.is_empty() { name.clone() } else { user.name.clone() }));
                        close = true;
                    }
                });
                if !said.is_empty() {
                    ui.add_space(6.0);
                    ui.label(egui::RichText::new("Lately").font(bold(12.5)).color(p.dim));
                    for t in said.iter().rev() {
                        bidi_label(ui, t, font(13.5), p.text, w - 26.0, 2);
                    }
                }
            });
        });
        let away = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| !shown.response.rect.contains(p)));
        if close || (away && a >= 1.0) || ui.input(|i| i.key_pressed(Key::Escape)) {
            c.card = None;
            c.card_info = None;
        }
    }

    // ------------------------------------------------------------------ mini player / full screen

    pub fn miniplayer(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some(now) = &self.now else { return };
        if !self.settings.miniplayer || self.player.is_none() || self.popout.is_some() {
            return;
        }
        let st = self.snap();
        if st.error.is_some() {
            return;
        }
        let p = self.pal;
        let title = format!("{}: {}", bidi::isolate(&now.user.name), now.title);
        let screen = ui.max_rect();
        let w = 400.0f32.min(screen.width() * 0.4);
        let h = (w * 9.0 / 16.0).round();
        let bar_h = 60.0;
        // rises into place when it appears
        let rise = appear(ui, Id::new("mini-in"), 0.25);
        let video = Rect::from_min_size(pos2(screen.right() - w - 16.0, screen.bottom() - h - bar_h - 16.0 + 40.0 * (1.0 - rise)), vec2(w, h));
        let bar = Rect::from_min_size(pos2(video.left(), video.bottom()), vec2(w, bar_h));
        egui::Area::new(Id::new("mini")).order(egui::Order::Middle).fixed_pos(video.min).show(ui.ctx(), |ui| {
            if rise < 1.0 {
                ui.multiply_opacity(rise);
            }
            let (all, _) = ui.allocate_exact_size(vec2(w, h + bar_h), Sense::hover());
            ui.painter().rect_filled(all.expand(1.0), 10.0, p.line);
            ui.painter().rect_filled(bar, egui::CornerRadius { nw: 0, ne: 0, sw: 10, se: 10 }, p.surface2);
            if self.only_sound() {
                self.sound_picture(ui, video);
            }
            let resp = ui.interact(video, Id::new("mini-video"), Sense::click());
            if resp.clicked() {
                acts.push(Act::Go(Page::Watch));
            }
            if resp.hovered() && self.settings.wheel_volume {
                let dy = wheel(ui);
                if dy != 0.0 {
                    self.change_volume(if dy > 0.0 { 5.0 } else { -5.0 });
                }
            }
            let frac = if st.duration > 0.0 { (st.time / st.duration).clamp(0.0, 1.0) as f32 } else { 0.0 };
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w, 2.0)), 0.0, p.line);
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w * frac, 2.0)), 0.0, p.accent);
            line_at(ui, bar.min + vec2(12.0, 11.0), &title, bold(13.5), p.text, w - 136.0);
            let (t, c) = if st.edge() { ("● LIVE".to_string(), LIVE) } else { (format!("{} / {}", clock(st.time), clock(st.duration)), p.dim) };
            ui.painter().text(bar.min + vec2(12.0, 32.0), Align2::LEFT_TOP, t, font(12.0), c);
            let b = |x: f32| Rect::from_center_size(pos2(bar.right() - x, bar.center().y), vec2(34.0, 34.0));
            if icon_button(ui, b(22.0), icon::CLOSE, 13.0, p, "Close").clicked() {
                self.close_video();
                return;
            }
            if icon_button(ui, b(60.0), if st.paused { icon::PLAY } else { icon::PAUSE }, 15.0, p, "Play / pause").clicked() {
                self.toggle_pause();
            }
            if icon_button(ui, b(98.0), icon::EXPAND, 14.0, p, "Expand (i)").clicked() {
                acts.push(Act::Go(Page::Watch));
            }
        });
        if self.now.is_some() && !self.only_sound() {
            self.video_rect = Some(video);
        }
    }

    pub fn watch_fullscreen(&mut self, ui: &mut Ui, full: Rect, acts: &mut Vec<Act>) {
        let (r, chat) = self.split_chat(full);
        let st = self.snap();
        // while the video shows, the bars are handed to mpv to draw over it, see-through
        // (fading out toward the middle); until then they're ours, solid
        let overlay = st.has_player && st.error.is_none() && self.now.is_some() && !(st.edge() && self.status.ended && st.eof);
        self.overlay_video = overlay;
        if !overlay {
            ui.painter().rect_filled(r, 0.0, Color32::BLACK);
        }
        let popup_open = egui::Popup::is_any_open(ui.ctx());
        let over = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| r.contains(pos));
        let near = Rect::from_min_max(pos2(r.left(), r.bottom() - CONTROLS_H - 20.0), r.max);
        let show = st.paused || !overlay || popup_open || (over && self.mouse_moved.elapsed().as_secs_f32() < 2.5) || ui.rect_contains_pointer(near);
        self.video_area(ui, r, acts);
        if show {
            let controls = Rect::from_min_size(pos2(r.left(), r.bottom() - CONTROLS_H), vec2(r.width(), CONTROLS_H));
            let below = Rect::from_min_max(pos2(r.left(), controls.top() - 90.0), r.max);
            if overlay {
                gradient(ui.painter(), below, &[(0.0, 0), (90.0 / below.height(), 120), (1.0, 200)]);
            }
            self.controls(ui, controls, false, acts);
            if let Some(n) = &self.now {
                let t = format!("{}: {}", bidi::isolate(&n.user.name), n.title);
                let top = Rect::from_min_size(r.min, vec2(r.width(), 52.0));
                let shade = Rect::from_min_size(r.min, vec2(r.width(), 110.0));
                if overlay {
                    gradient(ui.painter(), shade, &[(0.0, 190), (0.5, 110), (1.0, 0)]);
                    self.overlay_rects.extend([below, shade]);
                } else {
                    ui.painter().rect_filled(top, 0.0, Color32::from_black_alpha(235));
                    self.video_holes.extend([controls, top]);
                }
                line_at(ui, pos2(r.left() + 20.0, top.center().y - 13.0), &t, bold(18.0), Color32::WHITE, r.width() - 40.0);
            }
            if overlay {
                let ppp = ui.ctx().pixels_per_point();
                self.overlay_origin = [(r.left() * ppp).round() as i32, (r.top() * ppp).round() as i32];
            }
            let left = (2.6 - self.mouse_moved.elapsed().as_secs_f32()).max(0.05);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(left));
        } else if over {
            ui.ctx().set_cursor_icon(egui::CursorIcon::None);
        }
        if let Some(cr) = chat {
            self.chat_panel(ui, cr, acts);
        }
    }

    /// Moves the mpv window over the reserved rect, cutting holes where our popups,
    /// menus and tooltips overlap it.
    pub fn place_video(&mut self) {
        let ctx = self.ctx.clone();
        let rect = self.video_rect.take();
        let mut holes = std::mem::take(&mut self.video_holes);
        if self.popout.is_some() {
            return; // the pop-out window has the video
        }
        let Some(pl) = &mut self.player else { return };
        let (active, size) = pl.snapshot(|s| (s.source.is_some() && s.error.is_none() && !matches!(s.source, Some(Source::Live(ref l)) if l.is_empty()), s.size));
        let Some(r) = rect.filter(|_| active) else {
            pl.place(None, vec![]);
            return;
        };
        // full screen on a screen of another shape: the bars glow with the video's colors
        let screen = r.width() as f64 / r.height().max(1.0) as f64;
        let video = size.0 as f64 / size.1.max(1) as f64;
        let fill = self.fullscreen && self.overlay_video && self.settings.ambient && size.0 > 0 && (video / screen - 1.0).abs() > 0.03;
        pl.fill(fill.then_some(screen));
        ctx.memory(|m| {
            for l in m.areas().visible_layer_ids() {
                // full screen's seek preview is drawn by mpv with the bars, no hole for it
                if l.id == Id::new("seek-tip") && self.fullscreen && self.overlay_video {
                    continue;
                }
                if matches!(l.order, egui::Order::Foreground | egui::Order::Tooltip | egui::Order::Debug) {
                    if let Some(a) = m.area_rect(l.id) {
                        holes.push(a.expand(2.0));
                    }
                }
            }
        });
        let ppp = ctx.pixels_per_point();
        let phys = [(r.left() * ppp).round() as i32, (r.top() * ppp).round() as i32, (r.width() * ppp).round() as i32, (r.height() * ppp).round() as i32];
        let local: Vec<[i32; 4]> = holes
            .iter()
            .filter_map(|h| {
                let i = h.intersect(r);
                (i.width() > 0.0 && i.height() > 0.0).then(|| {
                    let x0 = ((i.left() - r.left()) * ppp).floor() as i32;
                    let y0 = ((i.top() - r.top()) * ppp).floor() as i32;
                    let x1 = ((i.right() - r.left()) * ppp).ceil() as i32;
                    let y1 = ((i.bottom() - r.top()) * ppp).ceil() as i32;
                    [x0, y0, x1, y1]
                })
            })
            .collect();
        pl.place(Some(phys), local);
    }
}

// ------------------------------------------------------------------ helpers

fn layer(url: &str) -> Layer {
    Layer { url: url.to_string(), name: String::new(), from: From::Twitch, effect: 0, by: String::new() }
}

/// Puts a word in place of the one being typed.
fn put_word(c: &mut Chat, word: &str) {
    let (at, _) = c.last_word();
    c.input.truncate(at);
    c.input.push_str(word);
    c.input.push(' ');
    c.pick = 0;
}

/// Tab: turns the word into the next thing it could be.
fn complete(c: &mut Chat, back: bool) {
    if let Some((start, list, i)) = c.tab.take() {
        if c.input.get(start..) == Some(format!("{} ", list[i]).as_str()) {
            let i = (i + if back { list.len() - 1 } else { 1 }) % list.len();
            c.input.truncate(start);
            c.input.push_str(&list[i]);
            c.input.push(' ');
            c.tab = Some((start, list, i));
            return;
        }
    }
    let (start, word) = c.last_word();
    let list = c.completions(word);
    if let Some(first) = list.first().cloned() {
        put_word(c, &first);
        c.tab = Some((start, list, 0));
    }
}

pub fn trim_num(s: f64) -> String {
    let t = format!("{s:.2}");
    t.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Mouse wheel movement this frame (raw, before any scroll area takes it).
fn wheel(ui: &Ui) -> f32 {
    ui.input(|i| i.raw.events.iter().map(|e| if let egui::Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).sum())
}

/// A button on the player that's a word.
fn text_button(ui: &mut Ui, r: Rect, salt: &str, label: &str, p: theme::Pal, fg: Color32, tip: &str) -> egui::Response {
    let resp = ui.interact(r, Id::new(salt), Sense::click());
    let h = hover_fade(ui, resp.id, resp.hovered());
    ui.painter().rect_filled(r, 16.0, p.hover.gamma_multiply(h));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, bold(13.0), fg);
    resp.on_hover_text(tip)
}

/// A round icon button whose icon morphs between `icons.0` (off) and `icons.1` (on): the old
/// one shrinks and fades as the new one grows in.
#[allow(clippy::too_many_arguments)]
fn morph_button(ui: &mut Ui, r: Rect, salt: &str, icons: (&str, &str), on: bool, size: f32, p: theme::Pal, fg: Color32, tip: &str) -> egui::Response {
    let resp = ui.interact(r, Id::new(salt), Sense::click());
    let h = hover_fade(ui, resp.id, resp.hovered());
    if h > 0.0 {
        let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
        ui.painter().circle_filled(r.center(), r.width().min(r.height()) / 2.0 * press, p.hover.gamma_multiply(h));
    }
    let t = ui.ctx().animate_bool_with_time_and_easing(resp.id.with("on"), on, 0.16, egui::emath::easing::cubic_out);
    for (ic, a) in [(icons.0, 1.0 - t), (icons.1, t)] {
        if a > 0.02 {
            ui.painter().text(r.center(), Align2::CENTER_CENTER, ic, icon_font(size * (0.6 + 0.4 * a)), fg.gamma_multiply(a));
        }
    }
    resp.on_hover_text(tip)
}

/// Fills `r` with black whose opacity runs top to bottom through `stops` (fraction, alpha).
fn gradient(painter: &egui::Painter, r: Rect, stops: &[(f32, u8)]) {
    let mut mesh = egui::Mesh::default();
    for (i, (f, a)) in stops.iter().enumerate() {
        let y = r.top() + r.height() * f.clamp(0.0, 1.0);
        let c = Color32::from_black_alpha(*a);
        mesh.colored_vertex(pos2(r.left(), y), c);
        mesh.colored_vertex(pos2(r.right(), y), c);
        if i > 0 {
            let b = (i as u32 - 1) * 2;
            mesh.add_triangle(b, b + 1, b + 2);
            mesh.add_triangle(b + 1, b + 3, b + 2);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::irc;

    #[test]
    fn times() {
        assert_eq!((clock(65.0), clock(3661.9), clock(-3.0)), ("1:05".into(), "1:01:01".into(), "0:00".into()));
    }

    #[test]
    fn tab_goes_through_what_a_word_can_be() {
        let mut c = Chat::default();
        for login in ["bobby", "bob"] {
            c.add(irc::Msg { login: login.into(), name: login.into(), text: "hi".into(), ..Default::default() }, &Default::default(), 0.0);
        }
        c.input = "hey @bo".into();
        complete(&mut c, false);
        assert_eq!(c.input, "hey @bob ");
        complete(&mut c, false);
        assert_eq!(c.input, "hey @bobby ");
        complete(&mut c, true);
        assert_eq!(c.input, "hey @bob ");
    }
}
