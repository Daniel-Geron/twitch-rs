//! Downloads on screen: the panel that asks what to save, and the Downloads page. The saving
//! itself is in `download.rs`.

use crate::app::{Act, App, Load, Msg, spawn};
use crate::bidi;
use crate::download::{self, Item, Job, Quality};
use crate::player::Source;
use crate::store::Saved;
use crate::theme::{Pal, bold, font, icon, icon_font};
use crate::tools;
use crate::views::{appear, bare_field, bidi_label, centered_note, icon_button, line_at, page, pill};
use crate::watch::clock;
use egui::{Align2, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const BAD: egui::Color32 = crate::theme::hex(0xe5484d);

/// The panel: what's about to be saved.
pub struct Ask {
    item: Item,
    qualities: Load<Vec<Quality>>,
    pick: usize,
    from: String,
    to: String,
}

impl Ask {
    fn secs(&self) -> f64 {
        match &self.item {
            Item::Video(v) => v.secs,
            Item::Clip(c) => c.secs,
        }
    }

    /// The part to save (`None`: to the end), or what's wrong with the times.
    fn range(&self) -> Result<(f64, Option<f64>), &'static str> {
        if matches!(self.item, Item::Clip(_)) {
            return Ok((0.0, None));
        }
        let (Some(from), Some(to)) = (download::parse_clock(&self.from), download::parse_clock(&self.to)) else {
            return Err("Write times like 1:02:03.");
        };
        let secs = self.secs();
        if from >= secs {
            return Err("That's after the end of the video.");
        }
        if to <= from {
            return Err("The end has to be after the start.");
        }
        Ok((from, (to < secs.floor()).then_some(to)))
    }
}

impl App {
    pub fn ask_download(&mut self, item: Item) {
        let secs = if let Item::Video(v) = &item { v.secs } else { 0.0 };
        let mut qualities = Load::default();
        qualities.loading = true;
        let it = item.clone();
        spawn(&self.tx, &self.wake, move || Msg::Qualities(it.id().to_string(), download::qualities(&it)));
        self.dl_ask = Some(Ask { item, qualities, pick: 0, from: "0:00".into(), to: clock(secs) });
    }

    pub fn got_qualities(&mut self, id: &str, r: Result<Vec<Quality>, String>) {
        if let Some(a) = self.dl_ask.as_mut().filter(|a| a.item.id() == id) {
            a.qualities.set(r.and_then(|q| if q.is_empty() { Err("Twitch sent no video.".into()) } else { Ok(q) }));
        }
    }

    /// Every frame: says when one ended, and remembers what was saved.
    pub fn downloads_tick(&mut self) {
        let mut say = None;
        for j in self.downloads.iter_mut().filter(|j| !j.told) {
            let Some(r) = j.state.outcome.lock().unwrap().clone() else { continue };
            j.told = true;
            match r {
                Ok(path) => {
                    say = Some(format!("Saved: {}", j.item.title()));
                    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
                    let path = path.to_string_lossy().into_owned();
                    let (thumb, game) = match &j.item {
                        Item::Video(v) => (v.thumb.clone(), v.game.clone()),
                        Item::Clip(c) => (c.thumb.clone(), c.game.clone()),
                    };
                    // (saved over one that was deleted: that one's row goes)
                    self.lib.saved.retain(|s| s.path != path);
                    self.lib.saved.insert(
                        0,
                        Saved {
                            title: j.item.title().to_string(),
                            user: j.item.user().name.clone(),
                            path,
                            when: chrono::Utc::now().timestamp(),
                            size,
                            channel: j.item.user().clone(),
                            thumb,
                            game,
                            at: 0.0,
                            secs: 0.0,
                        },
                    );
                    self.lib.saved.truncate(100);
                    self.lib_dirty = true;
                    self.saved_checked = None;
                }
                Err(e) if !j.state.cancelled() => say = Some(format!("Couldn't save {}: {e}", j.item.title())),
                Err(_) => {}
            }
        }
        // (saved ones are in the list below, cancelled ones are gone; failures stay to be read)
        self.downloads.retain(|j| !j.told || (matches!(&*j.state.outcome.lock().unwrap(), Some(Err(_))) && !j.state.cancelled()));
        if let Some(s) = say {
            self.toast(s);
        }
    }

    /// Stops what's running, so no half files stay behind.
    pub fn downloads_stop(&mut self) {
        for j in &self.downloads {
            j.state.cancel();
        }
        let t = Instant::now();
        while self.downloads.iter().any(|j| j.state.running()) && t.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How far along everything being saved is, together.
    pub fn downloads_progress(&self) -> Option<f32> {
        let run: Vec<f32> = self.downloads.iter().filter(|j| !j.told).map(|j| j.state.progress()).collect();
        (!run.is_empty()).then(|| run.iter().sum::<f32>() / run.len() as f32)
    }

    pub fn download_panel(&mut self, ui: &mut Ui) {
        let Some(mut a) = self.dl_ask.take() else { return };
        if self.fullscreen {
            return;
        }
        let p = self.pal;
        let k = appear(ui, Id::new("dl-in").with(a.item.id()), 0.16);
        // where the video is, when it's the one playing
        let at = match (&self.now, &self.player, &a.item) {
            (Some(n), Some(pl), Item::Video(v)) if n.source == Source::Vod(v.id.clone()) => Some(pl.snapshot(|s| s.time)),
            _ => None,
        };
        let (mut close, mut go) = (false, false);
        const W: f32 = 420.0;
        egui::Area::new(Id::new("dl-panel")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, vec2(0.0, 12.0 * (1.0 - k))).show(ui.ctx(), |ui| {
            ui.multiply_opacity(k);
            egui::Frame::new().fill(p.surface2).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(20).show(ui, |ui| {
                ui.set_width(W);
                let (hr, _) = ui.allocate_exact_size(vec2(W, 28.0), Sense::hover());
                ui.painter().text(hr.left_center(), Align2::LEFT_CENTER, if matches!(a.item, Item::Clip(_)) { "Download clip" } else { "Download video" }, bold(19.0), p.text);
                close |= icon_button(ui, Rect::from_center_size(hr.right_center() - vec2(12.0, 0.0), vec2(30.0, 30.0)), icon::CLOSE, 11.0, p, "").clicked();
                ui.add_space(2.0);
                bidi_label(ui, &format!("{}  •  {}", a.item.user().name, a.item.title()), font(13.5), p.dim, W, 2);
                ui.add_space(12.0);

                if let Some(e) = &a.qualities.error {
                    ui.label(egui::RichText::new(e).color(BAD));
                    return;
                }
                let Some(qs) = &a.qualities.data else {
                    ui.label(egui::RichText::new("Asking Twitch for the qualities…").color(p.dim));
                    return;
                };
                ui.label(egui::RichText::new("Quality").font(bold(14.0)).color(p.text));
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    for (i, q) in qs.iter().enumerate() {
                        if crate::views::chip(ui, &q.name, a.pick == i, p).clicked() {
                            a.pick = i;
                        }
                    }
                });
                if matches!(a.item, Item::Video(_)) {
                    ui.add_space(12.0);
                    ui.label(egui::RichText::new("Part to save").font(bold(14.0)).color(p.text));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        for (label, key, text) in [("From", "dl-from", &mut a.from), ("to", "dl-to", &mut a.to)] {
                            ui.label(egui::RichText::new(label).color(p.dim));
                            let (fr, _) = ui.allocate_exact_size(vec2(84.0, 32.0), Sense::hover());
                            ui.painter().rect(fr, 8.0, p.field, Stroke::new(1.0, p.line), StrokeKind::Inside);
                            let mut f = ui.new_child(egui::UiBuilder::new().max_rect(fr.shrink2(vec2(9.0, 6.0))).id_salt(key));
                            bare_field(&mut f);
                            bidi::text_edit(&mut f, text, font(14.5), false, key, |t| t.frame(egui::Frame::NONE).desired_width(f32::INFINITY));
                            if let Some(t) = at {
                                if ui.button("Now").on_hover_text("Where the video is playing").clicked() {
                                    *text = clock(t);
                                }
                            }
                        }
                    });
                }
                ui.add_space(12.0);
                let range = a.range();
                let q = &qs[a.pick.min(qs.len() - 1)];
                let (about, color) = match &range {
                    Err(e) => (e.to_string(), BAD),
                    Ok((from, to)) => {
                        let secs = to.unwrap_or(a.secs()) - from;
                        let mut t = if q.kbps > 0 { format!("{}, about {}. ", clock(secs), download::size((q.kbps as f64 * 125.0 * secs) as u64)) } else { String::new() };
                        if *from > 0.0 || to.is_some() {
                            t.push_str("It can start and end up to 10 seconds outside these times. ");
                        }
                        if tools::ffmpeg().is_none() && matches!(a.item, Item::Video(_)) {
                            t.push_str("ffmpeg isn't installed, so this will be a .ts file instead of an MP4.");
                        }
                        (t, p.dim)
                    }
                };
                if !about.is_empty() {
                    ui.add(egui::Label::new(egui::RichText::new(about.trim()).font(font(13.0)).color(color)).wrap());
                    ui.add_space(12.0);
                }
                let (br, _) = ui.allocate_exact_size(vec2(W, 38.0), Sense::hover());
                let dr = Rect::from_min_size(pos2(br.right() - 120.0, br.top()), vec2(120.0, 38.0));
                ui.add_enabled_ui(range.is_ok(), |ui| go = pill(ui, dr, "Download", true, p).clicked());
                close |= pill(ui, Rect::from_min_size(pos2(dr.left() - 100.0, br.top()), vec2(90.0, 38.0)), "Cancel", false, p).clicked();
            });
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            close = true;
        }
        if go {
            if let (Some(q), Ok((from, to))) = (a.qualities.data.as_ref().and_then(|q| q.get(a.pick)), a.range()) {
                let wake = self.wake.clone();
                self.downloads.push(download::start(a.item, q.clone(), from, to, self.settings.downloads(), move || wake()));
                self.toast("Downloading. It's on the Downloads page.");
            }
        } else if !close {
            self.dl_ask = Some(a);
        }
    }

    pub fn downloads_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        let dir = self.settings.downloads();
        // files moved or deleted since don't show (looked up every few seconds)
        if self.saved_checked.is_none_or(|t| t.elapsed() > Duration::from_secs(4)) {
            self.saved_checked = Some(Instant::now());
            self.saved_there = self.lib.saved.iter().filter(|s| std::path::Path::new(&s.path).is_file()).cloned().collect();
        }
        page(ui, "downloads", |ui| {
            let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
            ui.painter().text(hr.left_center(), Align2::LEFT_CENTER, "Downloads", bold(20.0), p.text);
            if pill(ui, Rect::from_min_size(pos2(hr.right() - 124.0, hr.top() + 1.0), vec2(124.0, 36.0)), "Open folder", false, p).clicked() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = open::that_detached(&dir);
            }
            ui.add_space(6.0);
            let w = ui.available_width();
            let mut gone = None;
            for (i, j) in self.downloads.iter().enumerate() {
                if job_row(ui, w, j, p) {
                    if j.told { gone = Some(i) } else { j.state.cancel() }
                }
            }
            if let Some(i) = gone {
                self.downloads.remove(i);
            }
            if self.downloads.iter().any(|j| !j.told) {
                ui.label(egui::RichText::new("Closing twitch-rs stops them.").font(font(13.0)).color(p.dim));
                ui.add_space(10.0);
            }
            if self.downloads.is_empty() && self.saved_there.is_empty() {
                centered_note(ui, p, icon::DOWNLOAD, "Nothing downloaded yet", "Right-click a broadcast or a clip, or use the download button under the one you're watching.");
            }
            let list = std::mem::take(&mut self.saved_there);
            for s in &list {
                self.saved_row(ui, w, s, acts);
            }
            self.saved_there = list;
        });
    }
}

/// One being saved, or that failed. True when its button was pressed.
fn job_row(ui: &mut Ui, w: f32, j: &Job, p: Pal) -> bool {
    let failed = j.state.outcome.lock().unwrap().as_ref().and_then(|r| r.as_ref().err().cloned());
    let (r, _) = ui.allocate_exact_size(vec2(w, 78.0), Sense::hover());
    ui.painter().rect_filled(r, 10.0, p.surface2);
    let (x, right) = (r.left() + 16.0, r.right() - 16.0);
    let br = Rect::from_min_size(pos2(right - 84.0, r.center().y - 17.0), vec2(84.0, 34.0));
    let tw = br.left() - x - 16.0;
    line_at(ui, pos2(x, r.top() + 11.0), &format!("{}  •  {}", bidi::isolate(&j.item.user().name), j.item.title()), bold(14.5), p.text, tw);
    let mut what = j.quality.name.clone();
    if j.from > 0.0 || j.to.is_some() {
        what.push_str(&format!(", {} to {}", clock(j.from), j.to.map_or("the end".into(), clock)));
    }
    let part = j.state.progress();
    let bytes = j.state.bytes.load(Relaxed);
    let (text, color) = match &failed {
        Some(e) => (e.clone(), BAD),
        None if j.state.cancelled() => ("Stopping…".into(), p.dim),
        None if !j.state.started.load(Relaxed) => (format!("{what}  •  waits for the one before it"), p.dim),
        None => {
            let mut t = format!("{what}  •  {:.0}%  •  {}", part * 100.0, download::size(bytes));
            // (once there's enough to tell)
            let spent = j.state.begun().map_or(0.0, |b| b.elapsed().as_secs_f32());
            if part > 0.01 && spent > 3.0 {
                t.push_str(&format!("  •  {} left", clock((spent / part * (1.0 - part)) as f64)));
            }
            (t, p.dim)
        }
    };
    line_at(ui, pos2(x, r.top() + 33.0), &text, font(13.0), color, tw);
    if failed.is_none() {
        let bar = Rect::from_min_size(pos2(x, r.bottom() - 17.0), vec2(tw, 5.0));
        ui.painter().rect_filled(bar, 2.5, p.line);
        ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * part.clamp(0.0, 1.0), 5.0)), 2.5, p.accent);
    }
    let pressed = pill(ui, br, if failed.is_some() { "Remove" } else { "Cancel" }, false, p).clicked();
    ui.add_space(8.0);
    pressed
}

impl App {
    fn saved_row(&mut self, ui: &mut Ui, w: f32, s: &Saved, acts: &mut Vec<Act>) {
        let p = self.pal;
        let (r, resp) = ui.allocate_exact_size(vec2(w, 76.0), Sense::click());
        if !ui.is_rect_visible(r) {
            return;
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if ui.rect_contains_pointer(r) {
            ui.painter().rect_filled(r, 10.0, p.hover);
        }
        let path = std::path::Path::new(&s.path);
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_uppercase();
        let sound = ext == "M4A";
        // its picture; what it is, when there's none
        let pic = Rect::from_min_size(r.min + vec2(8.0, 6.5), vec2(112.0, 63.0));
        let there = !s.thumb.is_empty() && self.images.get(&s.thumb, 440).is_some();
        if there {
            self.picture(ui, pic, &s.thumb, 440, 8);
        } else {
            ui.painter().rect_filled(pic, 8.0, p.surface);
        }
        if !there || sound {
            let c = if there { egui::Color32::WHITE } else { p.dim };
            if there {
                ui.painter().rect_filled(pic, 8.0, egui::Color32::from_black_alpha(120));
            }
            ui.painter().text(pic.center(), Align2::CENTER_CENTER, if sound { icon::AUDIO } else { icon::PLAY }, icon_font(19.0), c);
        }
        if s.at > 0.0 && s.secs > 0.0 {
            let bar = Rect::from_min_max(pos2(pic.left() + 6.0, pic.bottom() - 8.0), pos2(pic.right() - 6.0, pic.bottom() - 5.0));
            ui.painter().rect_filled(bar, 1.5, egui::Color32::from_white_alpha(110));
            ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * (s.at / s.secs).clamp(0.0, 1.0) as f32, 3.0)), 1.5, p.accent);
        }
        let x = pic.right() + 14.0;
        let tw = r.right() - 96.0 - x;
        line_at(ui, pos2(x, r.top() + 17.0), &s.title, bold(14.5), p.text, tw);
        let mut facts = [bidi::isolate(&s.user).as_str(), &ext, &download::size(s.size), &crate::tw::ago(s.when)].join("  •  ");
        if s.at > 0.0 {
            facts.push_str(&format!("  •  at {} of {}", clock(s.at), clock(s.secs)));
        }
        line_at(ui, pos2(x, r.top() + 39.0), &facts, font(13.0), p.dim, tw);
        let b = |x: f32| Rect::from_center_size(pos2(r.right() - x, r.center().y), vec2(36.0, 36.0));
        if icon_button(ui, b(28.0), icon::DELETE, 15.0, p, "Move to the Recycle Bin").clicked() {
            acts.push(Act::DeleteSaved(s.path.clone()));
        } else if icon_button(ui, b(68.0), icon::FOLDER, 15.0, p, "Show in folder").clicked() {
            tools::show_in_folder(path);
        } else if resp.clicked() {
            acts.push(Act::Saved(s.clone(), false));
        }
        resp.context_menu(|ui| {
            ui.set_min_width(210.0);
            if s.at > 0.0 && ui.button(format!("{}   From the start", icon::REWIND)).clicked() {
                acts.push(Act::Saved(s.clone(), true));
            }
            if ui.button(format!("{}   Open in another player", icon::POPOUT)).clicked() {
                let _ = open::that_detached(path);
            }
            if ui.button(format!("{}   Show in folder", icon::FOLDER)).clicked() {
                tools::show_in_folder(path);
            }
            if ui.button(format!("{}   Move to the Recycle Bin", icon::DELETE)).clicked() {
                acts.push(Act::DeleteSaved(s.path.clone()));
            }
        });
    }
}
