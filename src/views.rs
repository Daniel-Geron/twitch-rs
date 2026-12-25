//! Drawing: the frame (top bar, sidebar), cards, and every page except the one you watch on
//! (see `watch.rs`).

use crate::app::{Act, App, CategoryState, CategoryTab, ChannelState, ChannelTab, Load, Page, SearchState, TagState};
use crate::bidi::{self, Tip};
use crate::download::Item;
use crate::store::{Animate, Deleted, ThemePref, Watched};
use crate::theme::{self, Pal, bold, font, icon, icon_font};
use crate::tw::{self, Category, Clip, Period, Stream, User, Video, ago, short, viewers};
use crate::watch::clock;
use egui::{Align2, Color32, CornerRadius, Id, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};

pub const TOP_H: f32 = 56.0;
const SIDE_W: f32 = 236.0;
const LIVE: Color32 = theme::hex(0xe5243b);
/// The settings section about ads.
pub const ADS: usize = 3;
const HAND: egui::CursorIcon = egui::CursorIcon::PointingHand;

/// Every key, for the list that `?` opens.
const SHORTCUTS: [(&str, &[(&str, &str)]); 2] = [
    (
        "Player",
        &[
            ("Space or K", "Play / pause"),
            ("← / →", "Back / forward 10 s"),
            ("J / L", "Back / forward 30 s"),
            ("0 to 9", "Jump to that tenth of a video"),
            ("< / >", "Slower / faster"),
            ("↑ / ↓", "Volume"),
            ("M", "Mute"),
            ("F", "Full screen"),
            ("T", "Theater mode"),
            ("C", "Show / hide chat"),
            ("I", "Mini player"),
            ("P", "Pop-out player"),
        ],
    ),
    (
        "App",
        &[
            ("/ or Ctrl+L", "Search"),
            ("Alt+← / Alt+→", "Back / forward a page"),
            ("Backspace", "Back"),
            ("Home", "Top of the page, start of a video"),
            ("F5", "Refresh"),
            ("Ctrl+,", "Settings"),
            ("Esc", "Close what's open"),
            ("? or F1", "This list"),
        ],
    ),
];

impl App {
    pub fn draw(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        // (full screen video: it fills the window itself, and its bars must stay see-through)
        let filling = self.fullscreen && matches!(self.page, Page::Watch);
        if !filling {
            ui.painter().rect_filled(full, 0.0, self.pal.bg);
        }
        self.backdrop = None;
        if !self.fullscreen {
            let tint = self.page_tint();
            let r = Rect::from_min_size(full.min, vec2(full.width(), full.height() * 0.6));
            crate::look::backdrop(ui.painter(), r, tint, self.pal.dark);
            self.backdrop = Some(crate::look::Backdrop { r, tint, dark: self.pal.dark });
        }
        let mut acts: Vec<Act> = vec![];
        self.video_rect = None;
        let mut page = std::mem::replace(&mut self.page, Page::Home);
        if filling {
            crate::frame::clear_caption();
            self.watch_fullscreen(ui, full, &mut acts);
        } else {
            let top = Rect::from_min_size(full.min, vec2(full.width(), TOP_H));
            // the menu button slides the sidebar in and out (where it has no room it comes over the page)
            let open = ui.ctx().animate_bool_with_time_and_easing(Id::new("sidebar-open"), self.settings.sidebar_open, 0.22, egui::emath::easing::cubic_out);
            let can_side = full.width() >= 900.0 && !matches!(page, Page::Watch);
            self.can_side = can_side;
            self.drawer &= !can_side;
            let side_w = if can_side { SIDE_W * open } else { 0.0 };
            let side = Rect::from_min_size(pos2(full.left(), top.bottom()), vec2(side_w, full.height() - TOP_H));
            let main = Rect::from_min_max(pos2(side.right(), top.bottom()), full.max);
            if side_w > 0.5 {
                let mut c = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(side.right() - SIDE_W, side.top()), vec2(SIDE_W, side.height()))).id_salt("side"));
                c.set_clip_rect(side);
                if open < 1.0 {
                    c.multiply_opacity(open);
                }
                self.sidebar(&mut c, &page, &mut acts);
            }
            // a new page fades in, rising a few points (not the one you watch on: its video is
            // a separate window, which can't fade)
            let key = page.key();
            let now = ui.input(|i| i.time);
            if key != self.page_key {
                self.page_key.clone_from(&key);
                self.page_since = now;
            }
            let raw = (((now - self.page_since) / 0.18) as f32).clamp(0.0, 1.0);
            self.page_fade = 1.0 - (1.0 - raw).powi(3);
            if raw < 1.0 {
                ui.ctx().request_repaint();
            }
            let ease = if matches!(page, Page::Watch) { 1.0 } else { self.page_fade };
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(main.translate(vec2(0.0, 10.0 * (1.0 - ease)))).id_salt(("main", key)));
            c.set_clip_rect(main);
            if ease < 1.0 {
                c.multiply_opacity(ease);
            }
            match &mut page {
                Page::Home => self.home(&mut c, &mut acts),
                Page::Browse => self.browse_page(&mut c, &mut acts),
                Page::Category(s) => self.category_page(&mut c, s, &mut acts),
                Page::Channel(s) => self.channel_page(&mut c, s, &mut acts),
                Page::Search(s) => self.search_page(&mut c, s, &mut acts),
                Page::Tag(s) => self.tag_page(&mut c, s, &mut acts),
                Page::Watch => self.watch_page(&mut c, &mut acts),
                Page::History => self.history_page(&mut c, &mut acts),
                Page::Downloads => self.downloads_page(&mut c, &mut acts),
                Page::Settings => self.settings_page(&mut c, &mut acts),
            }
            // top bar last, so the suggestions drop-down is above the page
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(top).id_salt("top"));
            self.topbar(&mut c, &mut acts);
            self.side_drawer(ui, full, &page, &mut acts);
        }
        self.page = page;
        if !matches!(self.page, Page::Watch) {
            self.miniplayer(ui, &mut acts);
        }
        self.download_panel(ui);
        self.shortcuts_panel(ui, full);
        self.toasts(ui, &mut acts);
        for a in acts {
            self.act(a);
        }
        self.place_video();
    }

    // ------------------------------------------------------------------ frame

    /// The sidebar over the page, where there's no room for it beside: in a narrow window, and
    /// next to a video.
    fn side_drawer(&mut self, ui: &mut Ui, full: Rect, page: &Page, acts: &mut Vec<Act>) {
        let k = ui.ctx().animate_bool_with_time_and_easing(Id::new("drawer-in"), self.drawer, 0.2, egui::emath::easing::cubic_out);
        if k <= 0.0 {
            return;
        }
        let body = Rect::from_min_max(pos2(full.left(), full.top() + TOP_H), full.max);
        if self.drawer && shade(ui, "drawer-shade", body) {
            self.drawer = false;
        }
        let at = body.min - vec2(SIDE_W * (1.0 - k), 0.0);
        egui::Area::new(Id::new("drawer")).order(egui::Order::Foreground).constrain(false).fade_in(false).fixed_pos(at).show(ui.ctx(), |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(SIDE_W, body.height()), Sense::hover());
            ui.painter().rect_filled(r, 0.0, self.pal.surface2);
            ui.painter().vline(r.right() - 0.5, r.y_range(), Stroke::new(1.0, self.pal.line));
            let mut c = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt("side"));
            c.set_clip_rect(r);
            let before = acts.len();
            self.sidebar(&mut c, page, acts);
            if acts.len() > before {
                self.drawer = false;
            }
        });
    }

    /// Every key there is.
    fn shortcuts_panel(&mut self, ui: &mut Ui, full: Rect) {
        if !self.shortcuts {
            return;
        }
        let p = self.pal;
        let k = appear(ui, Id::new("keys-in"), 0.16);
        let mut close = shade(ui, "keys-shade", full);
        const COL: f32 = 310.0;
        const W: f32 = COL * 2.0 + 30.0;
        egui::Area::new(Id::new("keys-panel")).order(egui::Order::Foreground).anchor(Align2::CENTER_CENTER, vec2(0.0, 12.0 * (1.0 - k))).show(ui.ctx(), |ui| {
            ui.multiply_opacity(k);
            egui::Frame::new().fill(p.surface2).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(20).show(ui, |ui| {
                ui.set_width(W);
                let (hr, _) = ui.allocate_exact_size(vec2(W, 28.0), Sense::hover());
                ui.painter().text(hr.left_center(), Align2::LEFT_CENTER, "Keyboard shortcuts", bold(19.0), p.text);
                close |= icon_button(ui, Rect::from_center_size(hr.right_center() - vec2(12.0, 0.0), vec2(30.0, 30.0)), icon::CLOSE, 11.0, p, "").clicked();
                ui.add_space(10.0);
                let rows = SHORTCUTS.iter().map(|s| s.1.len()).max().unwrap_or(0);
                let (r, _) = ui.allocate_exact_size(vec2(W, 28.0 + rows as f32 * 29.0), Sense::hover());
                for (i, (name, keys)) in SHORTCUTS.iter().enumerate() {
                    let x = r.left() + i as f32 * (COL + 30.0);
                    ui.painter().text(pos2(x, r.top() + 10.0), Align2::LEFT_CENTER, *name, bold(14.0), p.dim);
                    for (j, (key, what)) in keys.iter().enumerate() {
                        let y = r.top() + 28.0 + 29.0 * j as f32 + 14.0;
                        let g = ui.painter().layout_no_wrap(key.to_string(), bold(13.0), p.text);
                        let kr = Rect::from_min_size(pos2(x, y - 11.5), vec2(g.size().x + 14.0, 23.0));
                        ui.painter().rect_filled(kr, 6.0, p.surface);
                        ui.painter().galley(pos2(kr.left() + 7.0, y - g.size().y / 2.0), g, p.text);
                        ui.painter().text(pos2(x + 128.0, y), Align2::LEFT_CENTER, *what, font(14.0), p.text);
                    }
                }
            });
        });
        self.shortcuts = !close;
    }

    /// The color the page is tinted with: the playing video's, else the app's violet.
    fn page_tint(&mut self) -> Color32 {
        let thumb = self.now.as_ref().filter(|_| self.settings.ambient).map(|n| fresh(&n.thumb));
        thumb.and_then(|t| self.images.glow(&t)).map(|g| g.tint).unwrap_or(self.pal.accent)
    }

    fn topbar(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        // also the window's title bar: no fill (the backdrop shows through), empty parts drag
        // the window, and the window buttons sit on the right
        let r = ui.max_rect();
        let p = self.pal;
        let cy = r.center().y;
        let mut controls: Vec<Rect> = vec![];
        let mut x = r.left() + 10.0;

        // menu, back, forward
        let mr = Rect::from_center_size(pos2(x + 18.0, cy), vec2(38.0, 38.0));
        controls.push(mr);
        if icon_button(ui, mr, icon::LIST, 17.0, p, "Menu").clicked() {
            if self.can_side {
                self.settings.sidebar_open = !self.settings.sidebar_open;
                self.settings_dirty = true;
            } else {
                self.drawer = !self.drawer;
            }
        }
        x += 44.0;
        let can_back = !self.back.is_empty();
        let can_fwd = !self.forward.is_empty();
        for (ic, enabled, tip, act) in [(icon::BACK, can_back, "Back (Alt+←)", Act::Back), (icon::FORWARD, can_fwd, "Forward (Alt+→)", Act::Forward)] {
            let br = Rect::from_center_size(pos2(x + 17.0, cy), vec2(34.0, 34.0));
            controls.push(br);
            if enabled {
                if icon_button(ui, br, ic, 13.0, p, tip).clicked() {
                    acts.push(act);
                }
            } else {
                ui.painter().text(br.center(), Align2::CENTER_CENTER, ic, icon_font(13.0), p.dim.gamma_multiply(0.35));
            }
            x += 36.0;
        }

        // logo: in a narrow window the search box needs the room, so it loses its name
        let narrow = r.width() < 820.0;
        let logo = Rect::from_min_size(pos2(x + 10.0, cy - 15.0), vec2(if narrow { 30.0 } else { 108.0 }, 30.0));
        controls.push(logo);
        let lr = ui.interact(logo, Id::new("logo"), Sense::click());
        let pic = Rect::from_min_size(logo.min, vec2(30.0, 30.0));
        let tex = self.logo(ui.ctx(), (30.0 * ui.ctx().pixels_per_point()).round() as usize);
        ui.painter().image(tex, pic, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        if !narrow {
            ui.painter().text(pos2(pic.right() + 8.0, cy), Align2::LEFT_CENTER, "Twitch", bold(19.0), p.text);
        }
        if lr.clicked() {
            acts.push(Act::Go(Page::Home));
        }
        lr.on_hover_text("Home");

        // window buttons (when the app draws the title bar)
        let mut right = r.right();
        let mut max_button = None;
        if crate::frame::custom() {
            let bw = 46.0;
            let close = Rect::from_min_max(pos2(right - bw, r.top()), pos2(right, r.bottom()));
            let max = close.translate(vec2(-bw, 0.0));
            let min = max.translate(vec2(-bw, 0.0));
            right = min.left() - 4.0;
            let glyph = |ui: &Ui, rr: Rect, ic: &str, c: Color32| {
                ui.painter().text(rr.center(), Align2::CENTER_CENTER, ic, icon_font(10.0), c);
            };
            let mresp = ui.interact(min, Id::new("win-min"), Sense::click());
            if mresp.hovered() {
                ui.painter().rect_filled(min, 0.0, p.hover);
            }
            glyph(ui, min, icon::MINIMIZE, p.text);
            if mresp.clicked() {
                crate::frame::minimize();
            }
            // Windows routes the pointer over the maximize button to the frame (for the snap
            // layouts), so its hover and click come from there
            let (hover, clicked) = crate::frame::max_button_state();
            let xresp = ui.interact(max, Id::new("win-max"), Sense::click());
            if hover || xresp.hovered() {
                ui.painter().rect_filled(max, 0.0, p.hover);
            }
            glyph(ui, max, if crate::frame::maximized() { icon::RESTORE } else { icon::MAXIMIZE }, p.text);
            if clicked || xresp.clicked() {
                crate::frame::toggle_maximize();
            }
            max_button = Some(max);
            let cresp = ui.interact(close, Id::new("win-close"), Sense::click());
            if cresp.hovered() {
                ui.painter().rect_filled(close, 0.0, theme::hex(0xc42b1c));
            }
            glyph(ui, close, icon::CLOSE, if cresp.hovered() { Color32::WHITE } else { p.text });
            if cresp.clicked() {
                crate::frame::close();
            }
            controls.extend([min, close]);
        }

        // you (signed in), settings, keep on top
        let mut rx = right - 26.0;
        if let Some(me) = self.me.data.as_ref().map(|m| m.user.clone()) {
            let ar = Rect::from_center_size(pos2(rx, cy), vec2(32.0, 32.0));
            controls.push(ar.expand(4.0));
            let resp = ui.interact(ar, Id::new("me-btn"), Sense::click());
            if resp.hovered() {
                ui.painter().circle_stroke(ar.center(), 18.0, Stroke::new(2.0, p.line));
            }
            self.avatar(ui, ar, &me);
            let resp = resp.tip(&me.name);
            egui::Popup::menu(&resp).show(|ui| {
                ui.set_min_width(200.0);
                bidi::label(ui, egui::RichText::new(&me.name).font(bold(15.0)).color(p.text));
                ui.separator();
                if ui.button(format!("{}   Your channel", icon::SUBS)).clicked() {
                    acts.push(Act::Channel(me.login.clone()));
                }
                if ui.button("Sign out").clicked() {
                    acts.push(Act::SignOut);
                }
            });
            rx -= 44.0;
        }
        let sr = Rect::from_center_size(pos2(rx, cy), vec2(38.0, 38.0));
        controls.push(sr);
        if icon_button(ui, sr, icon::SETTINGS, 17.0, p, "Settings (Ctrl+,)").clicked() {
            acts.push(Act::Go(Page::Settings));
        }
        let mut icons_left = sr.left();
        if !narrow {
            rx -= 42.0;
            let pr = Rect::from_center_size(pos2(rx, cy), vec2(38.0, 38.0));
            controls.push(pr);
            if self.on_top {
                ui.painter().rect_filled(pr.shrink(2.0), 17.0, p.surface);
            }
            if icon_button(ui, pr, if self.on_top { icon::UNPIN } else { icon::PIN }, 15.0, p, if self.on_top { "Stop keeping on top" } else { "Keep window on top" }).clicked() {
                let on = !self.on_top;
                self.set_on_top(on);
                self.settings.always_on_top = on;
                self.settings_dirty = true;
            }
            rx -= 42.0;
            let rr = Rect::from_center_size(pos2(rx, cy), vec2(38.0, 38.0));
            controls.push(rr);
            if icon_button(ui, rr, icon::REFRESH, 15.0, p, "Refresh (F5)").clicked() {
                acts.push(Act::Refresh);
            }
            icons_left = rr.left();
            if let Some(part) = self.downloads_progress() {
                rx -= 42.0;
                let dr = Rect::from_center_size(pos2(rx, cy), vec2(38.0, 38.0));
                controls.push(dr);
                if icon_button(ui, dr, icon::DOWNLOAD, 13.0, p, &format!("Downloading: {:.0}%", part * 100.0)).clicked() {
                    acts.push(Act::Go(Page::Downloads));
                }
                ui.painter().circle_stroke(dr.center(), 14.0, Stroke::new(2.0, p.line));
                let arc = |i: usize| {
                    let a = std::f32::consts::TAU * (part * i as f32 / 40.0 - 0.25);
                    dr.center() + 14.0 * vec2(a.cos(), a.sin())
                };
                ui.painter().line((0..=40).map(arc).collect(), Stroke::new(2.0, p.accent));
                icons_left = dr.left();
            }
        }
        self.search_box(ui, logo.right() + 24.0, icons_left - 14.0, &mut controls, acts);
        crate::frame::set_caption(ui.ctx(), r, &controls, max_button);
    }

    /// The app's icon as a texture of `px` pixels.
    fn logo(&mut self, ctx: &egui::Context, px: usize) -> egui::TextureId {
        let id = Id::new(("logo-tex", px));
        if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
            return t.id();
        }
        let img = egui::ColorImage::from_rgba_unmultiplied([px, px], &crate::icon::smooth(px));
        let t = ctx.load_texture("logo", img, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, t.clone()));
        t.id()
    }

    fn search_box(&mut self, ui: &mut Ui, left: f32, right: f32, controls: &mut Vec<Rect>, acts: &mut Vec<Act>) {
        let p = self.pal;
        let r = ui.max_rect();
        let cy = r.center().y;
        let w = (right - left).clamp(120.0, 560.0);
        let sx = (r.center().x - w / 2.0).min(right - w).max(left);
        let sbox = Rect::from_min_size(pos2(sx, cy - 19.0), vec2(w, 38.0));
        controls.push(sbox);
        let focused = self.search_focus_active();
        let sresp = ui.interact(sbox, Id::new("search-area"), Sense::click());
        let fill = if focused { p.bg } else if sresp.hovered() { p.surface } else { p.field };
        ui.painter().rect(sbox, CornerRadius::same(19), fill, Stroke::new(1.0, if focused { p.link } else { p.line }), StrokeKind::Inside);
        let icon_c = pos2(sbox.left() + 20.0, cy);
        ui.painter().text(icon_c, Align2::CENTER_CENTER, icon::SEARCH, icon_font(15.0), p.dim);
        let has_text = !self.search_text.is_empty();
        let field = Rect::from_min_max(pos2(sbox.left() + 38.0, sbox.top()), pos2(sbox.right() - if has_text { 38.0 } else { 14.0 }, sbox.bottom()));
        if sresp.clicked() {
            self.search_focus = true;
        }
        // followed channels (live ones first) and categories that match, and recent searches
        let mut rows: Vec<(Option<User>, String)> = vec![];
        let live: Vec<String> = if focused { self.live_follows().into_iter().map(|s| s.user.login).collect() } else { vec![] };
        if focused {
            let q = self.search_text.trim().to_lowercase();
            if !q.is_empty() {
                let mut all: Vec<&User> = self.lib.follows.iter().chain(self.me.data.iter().flat_map(|m| m.follows.iter())).filter(|u| u.login.contains(&q) || u.name.to_lowercase().contains(&q)).collect();
                all.sort_by_key(|u| !live.contains(&u.login));
                for u in all {
                    if rows.len() < 6 && !rows.iter().any(|r| r.0.as_ref().is_some_and(|x| x.login == u.login)) {
                        rows.push((Some(u.clone()), u.name.clone()));
                    }
                }
                // (a category: a "user" with no login, its slug where the picture goes)
                for c in self.lib.categories.iter().filter(|c| c.name.to_lowercase().contains(&q)).take(3) {
                    rows.push((Some(User { login: String::new(), id: c.slug.clone(), name: c.name.clone(), avatar: c.art.clone() }), c.name.clone()));
                }
            }
            rows.extend(self.lib.searches.iter().filter(|s| s.to_lowercase().contains(&q) && s.to_lowercase() != q).take(6).map(|s| (None, s.clone())));
            // the arrow keys go through them (taken before the text box sees them)
            if !rows.is_empty() {
                let n = rows.len();
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                    self.suggest_sel = Some(self.suggest_sel.map_or(0, |i| (i + 1).min(n - 1)));
                }
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                    self.suggest_sel = self.suggest_sel.and_then(|i| i.checked_sub(1));
                }
            }
            self.suggest_sel = self.suggest_sel.filter(|i| *i < rows.len());
        } else {
            self.suggest_sel = None;
        }
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field.shrink2(vec2(2.0, 5.0))));
        bare_field(&mut child);
        let te = bidi::text_edit(&mut child, &mut self.search_text, font(15.5), false, "search", |t| {
            t.id(Id::new("search-box")).hint_text("Search, or paste a Twitch link").frame(egui::Frame::NONE).desired_width(f32::INFINITY).vertical_align(egui::Align::Center)
        });
        if te.changed() {
            self.suggest_sel = None;
        }
        if std::mem::take(&mut self.search_focus) {
            // like a browser's address bar: focusing selects what's there, so typing replaces it
            te.request_focus();
            let id = Id::new("search-box");
            if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                let n = self.search_text.chars().count();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                st.store(ui.ctx(), id);
            }
        }
        if has_text {
            let cr = Rect::from_center_size(pos2(sbox.right() - 20.0, cy), vec2(30.0, 30.0));
            if icon_button(ui, cr, icon::CLOSE, 11.0, p, "Clear").clicked() {
                self.search_text.clear();
                self.search_focus = true;
            }
        }
        if te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            match self.suggest_sel.take().and_then(|i| rows.get(i).cloned()) {
                Some((Some(u), _)) if u.login.is_empty() => acts.push(Act::Category(u.id)),
                Some((Some(u), _)) => acts.push(Act::Channel(u.login)),
                Some((None, text)) => acts.push(Act::Search(text)),
                None if !self.search_text.trim().is_empty() => acts.push(Act::Search(self.search_text.clone())),
                None => {}
            }
            return;
        }
        if !focused || rows.is_empty() {
            return;
        }
        let sel = self.suggest_sel;
        egui::Area::new(Id::new("suggest")).order(egui::Order::Foreground).fixed_pos(pos2(sbox.left(), sbox.bottom() + 6.0)).show(ui.ctx(), |ui| {
            egui::Frame::popup(ui.style()).corner_radius(14).inner_margin(egui::Margin::symmetric(0, 8)).show(ui, |ui| {
                ui.set_width(sbox.width());
                for (i, (user, text)) in rows.into_iter().enumerate() {
                    let (rr, resp) = ui.allocate_exact_size(vec2(sbox.width(), 36.0), Sense::click());
                    let resp = resp.on_hover_cursor(HAND);
                    if resp.hovered() || sel == Some(i) {
                        ui.painter().rect_filled(rr, 0.0, p.hover);
                    }
                    let c = pos2(rr.left() + 22.0, rr.center().y);
                    match &user {
                        Some(u) if u.login.is_empty() => self.picture(ui, Rect::from_center_size(c, vec2(18.0, 24.0)), &u.avatar, 188, 3),
                        Some(u) => {
                            self.avatar(ui, Rect::from_center_size(c, vec2(24.0, 24.0)), u);
                            if live.contains(&u.login) {
                                ui.painter().circle_stroke(c, 13.5, Stroke::new(2.0, LIVE));
                            }
                        }
                        None => {
                            ui.painter().text(c, Align2::CENTER_CENTER, icon::HISTORY, icon_font(14.0), p.dim);
                        }
                    }
                    // what kind of row it is, at the right
                    let kind = match &user {
                        Some(u) if u.login.is_empty() => Some(("Category", p.dim)),
                        Some(u) if live.contains(&u.login) => Some(("LIVE", LIVE)),
                        _ => None,
                    };
                    if let Some((k, kc)) = kind {
                        ui.painter().text(pos2(rr.right() - 16.0, rr.center().y), Align2::RIGHT_CENTER, k, bold(11.5), kc);
                    }
                    // recent searches can be taken off the list
                    let forget = Rect::from_center_size(pos2(rr.right() - 22.0, rr.center().y), vec2(28.0, 28.0));
                    let over_forget = user.is_none() && ui.rect_contains_pointer(forget);
                    if user.is_none() && (resp.hovered() || sel == Some(i)) {
                        if over_forget {
                            ui.painter().rect_filled(forget, 14.0, p.surface);
                        }
                        ui.painter().text(forget.center(), Align2::CENTER_CENTER, icon::CLOSE, icon_font(10.0), if over_forget { p.text } else { p.dim });
                    }
                    line_at(ui, pos2(rr.left() + 46.0, rr.center().y - 10.0), &text, bold(15.0), p.text, rr.width() - if user.is_none() { 90.0 } else { 60.0 });
                    // a press (not click): the text box loses focus on mouse down
                    if resp.is_pointer_button_down_on() || resp.clicked() {
                        acts.push(match user {
                            Some(u) if u.login.is_empty() => Act::Category(u.id),
                            Some(u) => Act::Channel(u.login),
                            None if over_forget => Act::ForgetSearch(text),
                            None => Act::Search(text),
                        });
                        ui.memory_mut(|m| m.surrender_focus(Id::new("search-box")));
                    }
                }
            });
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, page: &Page, acts: &mut Vec<Act>) {
        let p = self.pal;
        let r = ui.max_rect();
        // the rows, in your order (dragged into place)
        let order = crate::store::nav_order(&self.settings.nav_order);
        let drag_id = Id::new("nav-drag");
        // (the row being dragged, where on it it was picked up)
        let dragging: Option<(String, f32)> = ui.data(|d| d.get_temp(drag_id));
        let mut moved: Option<(String, String)> = None;
        egui::ScrollArea::vertical().id_salt("side-scroll").auto_shrink([false, false]).show(ui, |ui| {
            ui.add_space(6.0);
            let mut slots = vec![];
            for key in &order {
                let (ic, label, on) = match *key {
                    "home" => (icon::HOME, "Home", matches!(page, Page::Home)),
                    "browse" => (icon::GLOBE, "Browse", matches!(page, Page::Browse | Page::Category(_) | Page::Tag(_))),
                    "history" => (icon::HISTORY, "Continue watching", matches!(page, Page::History)),
                    "downloads" => (icon::DOWNLOAD, "Downloads", matches!(page, Page::Downloads)),
                    _ => (icon::SETTINGS, "Settings", matches!(page, Page::Settings)),
                };
                let (rr, resp) = ui.allocate_exact_size(vec2(r.width(), 40.0), Sense::click_and_drag());
                let held = dragging.as_ref().is_some_and(|(k, _)| k == key);
                // rows glide to their new places as the order changes
                let y = ui.ctx().animate_value_with_time(Id::new(("nav-y", key)), rr.top(), 0.12);
                let mut row = Rect::from_min_size(pos2(rr.left(), y), rr.size()).shrink2(vec2(12.0, 0.0));
                if let (true, Some((_, grab)), Some(ptr)) = (held, &dragging, ui.ctx().pointer_interact_pos()) {
                    row = Rect::from_min_size(pos2(row.left(), ptr.y - grab), row.size());
                }
                slots.push((*key, rr, row, held, ic, label, on));
                if resp.drag_started() {
                    let grab = resp.interact_pointer_pos().map_or(20.0, |p| p.y - rr.top());
                    ui.data_mut(|d| d.insert_temp(drag_id, (key.to_string(), grab)));
                }
                if resp.dragged() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                }
                // (a category or tag page lights up Browse, but Browse itself isn't open)
                if resp.clicked() && on && !matches!(page, Page::Category(_) | Page::Tag(_)) {
                    // the page that's open: back to its top
                    ui.data_mut(|d| d.insert_temp(Id::new("scroll-top"), true));
                } else if resp.clicked() {
                    acts.push(Act::Go(match *key {
                        "home" => Page::Home,
                        "browse" => Page::Browse,
                        "history" => Page::History,
                        "downloads" => Page::Downloads,
                        _ => Page::Settings,
                    }));
                }
            }
            // the held row swaps places with the one it's dragged over
            if let (Some((k, _)), Some(ptr)) = (&dragging, ui.ctx().pointer_interact_pos()) {
                if let Some(over) = slots.iter().find(|s| s.0 != k && s.1.contains(pos2(s.1.center().x, ptr.y))) {
                    moved = Some((k.clone(), over.0.to_string()));
                }
            }
            let painter = ui.painter().clone();
            // the held row last, over the others
            slots.sort_by_key(|s| s.3);
            for (_, rr, row, held, ic, label, on) in slots {
                if held {
                    painter.rect(row, 10.0, p.surface, Stroke::new(1.0, p.line), StrokeKind::Inside);
                } else if on || ui.rect_contains_pointer(rr) && dragging.is_none() {
                    painter.rect_filled(row, 10.0, if on { p.surface } else { p.hover });
                }
                painter.text(pos2(row.left() + 14.0, row.center().y), Align2::LEFT_CENTER, ic, icon_font(17.0), p.text);
                painter.text(pos2(row.left() + 50.0, row.center().y), Align2::LEFT_CENTER, label, if on { bold(14.0) } else { font(14.0) }, p.text);
            }
            ui.add_space(8.0);
            ui.painter().hline(r.left() + 12.0..=r.right() - 12.0, ui.cursor().top(), Stroke::new(1.0, p.line));
            ui.add_space(12.0);
            self.side_channels(ui, r, acts);
            ui.add_space(20.0);
        });
        if dragging.is_some() {
            ui.ctx().request_repaint();
            if !ui.input(|i| i.pointer.any_down()) {
                ui.data_mut(|d| d.remove::<(String, f32)>(drag_id));
                self.settings_dirty = true;
            }
        }
        if let Some((from, to)) = moved {
            let mut o: Vec<String> = order.iter().map(|k| k.to_string()).collect();
            if let (Some(i), Some(j)) = (o.iter().position(|k| *k == from), o.iter().position(|k| *k == to)) {
                let k = o.remove(i);
                o.insert(j, k);
            }
            self.settings.nav_order = o;
        }
    }

    /// The sidebar's channels: followed ones that are live, then the rest; without any, the
    /// most watched right now.
    fn side_channels(&mut self, ui: &mut Ui, r: Rect, acts: &mut Vec<Act>) {
        let p = self.pal;
        let heading = |ui: &mut Ui, t: &str| {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(egui::RichText::new(t).font(bold(14.0)).color(p.dim));
            });
            ui.add_space(2.0);
        };
        let live = self.live_follows();
        let offline = self.offline_follows();
        let none = live.is_empty() && offline.is_empty();
        let shown: Vec<Stream> = if none { self.browse.data.iter().flat_map(|b| b.0.iter()).filter(|s| self.shows(s)).take(12).cloned().collect() } else { live };
        if !shown.is_empty() {
            heading(ui, if none { "Popular now" } else { "Followed, live" });
        }
        for s in shown {
            let (rr, resp) = ui.allocate_exact_size(vec2(r.width(), 46.0), Sense::click());
                let resp = resp.on_hover_cursor(HAND);
            let row = rr.shrink2(vec2(12.0, 0.0));
            let h = hover_fade(ui, resp.id, resp.hovered());
            ui.painter().rect_filled(row, 10.0, p.hover.gamma_multiply(h));
            self.avatar(ui, Rect::from_center_size(pos2(row.left() + 26.0, row.center().y), vec2(30.0, 30.0)), &s.user);
            let viewers = short(s.viewers);
            let vw = if self.settings.hide_viewers { 0.0 } else { text_w(ui, &viewers, font(12.5)) };
            line_at(ui, pos2(row.left() + 50.0, row.top() + 5.0), &s.user.name, bold(14.0), p.text, row.width() - 76.0 - vw);
            line_at(ui, pos2(row.left() + 50.0, row.top() + 24.0), &s.game, font(12.0), p.dim, row.width() - 60.0);
            if !self.settings.hide_viewers {
                ui.painter().text(pos2(row.right() - 10.0, row.top() + 14.0), Align2::RIGHT_CENTER, viewers, font(12.5), p.text);
                ui.painter().circle_filled(pos2(row.right() - 17.0 - vw, row.top() + 14.5), 3.5, LIVE);
            }
            let resp = resp.on_hover_ui(|ui| {
                ui.set_max_width(320.0);
                bidi_label(ui, &s.title, font(14.0), p.text, 300.0, 3);
            });
            self.stream_menu(&resp, &s, acts);
            if resp.clicked() {
                acts.push(Act::Watch(s));
            }
        }
        if !offline.is_empty() {
            ui.add_space(10.0);
            heading(ui, "Offline");
            // a long list folds, so the live ones above stay easy to find
            const FOLDED: usize = 8;
            let more = offline.len().saturating_sub(FOLDED);
            let n = if self.side_all { offline.len() } else { FOLDED };
            for u in offline.into_iter().take(n) {
                let (rr, resp) = ui.allocate_exact_size(vec2(r.width(), 36.0), Sense::click());
                let resp = resp.on_hover_cursor(HAND);
                if !ui.is_rect_visible(rr) {
                    continue;
                }
                let row = rr.shrink2(vec2(12.0, 0.0));
                let h = hover_fade(ui, resp.id, resp.hovered());
                ui.painter().rect_filled(row, 10.0, p.hover.gamma_multiply(h));
                self.avatar(ui, Rect::from_center_size(pos2(row.left() + 26.0, row.center().y), vec2(24.0, 24.0)), &u);
                line_at(ui, pos2(row.left() + 50.0, row.center().y - 10.0), &u.name, font(14.0), p.dim, row.width() - 60.0);
                if resp.clicked() {
                    acts.push(Act::Channel(u.login));
                }
            }
            if more > 0 {
                let (rr, resp) = ui.allocate_exact_size(vec2(r.width(), 32.0), Sense::click());
                let resp = resp.on_hover_cursor(HAND);
                let row = rr.shrink2(vec2(12.0, 0.0));
                let h = hover_fade(ui, resp.id, resp.hovered());
                ui.painter().rect_filled(row, 10.0, p.hover.gamma_multiply(h));
                let (ic, label) = if self.side_all { (icon::UP, "Show less".to_string()) } else { (icon::DOWN, format!("Show {more} more")) };
                ui.painter().text(pos2(row.left() + 26.0, row.center().y), Align2::CENTER_CENTER, ic, icon_font(12.0), p.link);
                ui.painter().text(pos2(row.left() + 50.0, row.center().y), Align2::LEFT_CENTER, label, bold(13.5), p.link);
                if resp.clicked() {
                    self.side_all = !self.side_all;
                }
            }
        }
    }

    fn toasts(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let Some((msg, at)) = &self.toast else { return };
        let undo = self.undo.is_some();
        // (time to read it and reach the button)
        let life = if undo { 7.0 } else { 3.5 };
        let age = at.elapsed().as_secs_f32();
        if age > life {
            (self.toast, self.undo) = (None, None);
            return;
        }
        // rises in, fades out at the end
        let msg = msg.clone();
        let screen = ui.ctx().content_rect();
        let p = self.pal;
        let rise = appear(ui, Id::new("toast").with(&msg), 0.22);
        let out = ((life - age) / 0.3).clamp(0.0, 1.0);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32((life - 0.3 - age).max(0.016)));
        egui::Area::new(Id::new("toast")).order(egui::Order::Tooltip).anchor(Align2::LEFT_BOTTOM, vec2(20.0, -20.0 + 16.0 * (1.0 - rise))).interactable(undo).show(ui.ctx(), |ui| {
            ui.multiply_opacity(rise * out);
            egui::Frame::new().fill(p.chip_on).corner_radius(8).inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
                ui.set_max_width((screen.width() - 40.0).min(520.0));
                let text = egui::RichText::new(msg).color(p.chip_on_text).font(font(14.0));
                ui.style_mut().interaction.selectable_labels = false;
                if !undo {
                    bidi::label(ui, text);
                    return;
                }
                ui.horizontal(|ui| {
                    bidi::label(ui, text);
                    ui.add_space(10.0);
                    let link = theme::pal(!p.dark).link;
                    let b = ui.add(egui::Label::new(egui::RichText::new("Undo").color(link).font(bold(14.0))).selectable(false).sense(Sense::click()));
                    if b.on_hover_cursor(HAND).clicked() {
                        acts.push(Act::Undo);
                    }
                });
            });
        });
    }

    // ------------------------------------------------------------------ pieces

    pub fn avatar(&mut self, ui: &Ui, r: Rect, u: &User) {
        if let Some(t) = self.images.get(&u.avatar, 150) {
            let fade = self.images.fade(&u.avatar);
            egui::Image::new(&t).corner_radius(CornerRadius::same((r.width() / 2.0) as u8)).tint(Color32::from_white_alpha((fade * 255.0) as u8)).paint_at(ui, r);
        } else {
            ui.painter().circle_filled(r.center(), r.width() / 2.0, theme::avatar_color(&u.name));
            let initial: String = u.name.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, bold(r.width() * 0.45), Color32::WHITE);
        }
    }

    /// A picture filling `r` (cropped to its shape), fading in when it arrives.
    pub fn picture(&mut self, ui: &Ui, r: Rect, url: &str, max_w: u32, radius: u8) {
        let p = self.pal;
        let Some(t) = self.images.get(url, max_w) else {
            let c = if self.images.failed(url) || url.is_empty() { p.surface } else { skeleton(ui, p) };
            ui.painter().rect_filled(r, radius, c);
            return;
        };
        let fade = self.images.fade(url);
        if fade < 1.0 {
            ui.painter().rect_filled(r, radius, p.surface);
        }
        let sz = t.size_vec2();
        let (have, want) = (sz.x / sz.y.max(1.0), r.width() / r.height().max(1.0));
        let uv = if have > want {
            let w = want / have;
            Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
        } else {
            let h = have / want;
            Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
        };
        egui::Image::new(&t).corner_radius(radius).tint(Color32::from_white_alpha((fade * 255.0) as u8)).uv(uv).paint_at(ui, r);
    }

    /// Right-click menu of a live channel.
    fn stream_menu(&mut self, resp: &egui::Response, s: &Stream, acts: &mut Vec<Act>) {
        resp.context_menu(|ui| {
            ui.set_min_width(210.0);
            if ui.button(format!("{}   Open channel", icon::PEOPLE)).clicked() {
                acts.push(Act::Channel(s.user.login.clone()));
            }
            if !s.game.is_empty() && ui.button(bidi::wt(ui, format!("{}   More {}", icon::GLOBE, s.game))).clicked() {
                acts.push(Act::Category(s.game_slug.clone()));
            }
            if self.lib.follows(&s.user.login) {
                if ui.button(format!("{}   Unfollow", icon::HEART)).clicked() {
                    acts.push(Act::Unfollow(s.user.login.clone()));
                }
            } else if !self.account_follows(&s.user.login) && ui.button(format!("{}   Follow", icon::HEART)).clicked() {
                acts.push(Act::Follow(s.user.clone()));
            }
            if ui.button(format!("{}   Copy link", icon::LINK)).clicked() {
                acts.push(Act::Copy(format!("https://www.twitch.tv/{}", s.user.login), "Link copied"));
            }
            ui.separator();
            if ui.button(format!("{}   Hide this channel", icon::HIDE)).clicked() {
                acts.push(Act::HideChannel(s.user.login.clone()));
            }
            if !s.game.is_empty() && ui.button(bidi::wt(ui, format!("{}   Hide {}", icon::HIDE, s.game))).clicked() {
                acts.push(Act::HideCategory(s.game.clone()));
            }
        });
    }

    /// Under a picture: the channel's picture, a title, its name, and one more line.
    /// Returns (clicked the channel, clicked the last line).
    fn caption(&mut self, ui: &mut Ui, r: Rect, title: &str, u: &User, last: &str, link: bool) -> (bool, bool) {
        let p = self.pal;
        let ar = Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(38.0, 38.0));
        let who = ui.interact(ar, ui.id().with(("av", &u.login, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_cursor(HAND);
        let x = if u.login.is_empty() && u.name.is_empty() {
            r.left()
        } else {
            self.avatar(ui, ar, u);
            ar.right() + 10.0
        };
        let w = r.right() - x;
        let g = bidi::galley(ui.painter(), title, bold(14.5), p.text, w, 2);
        let gx = bidi::draw_x(&g, x, x + g.size().x);
        let h = g.size().y;
        ui.painter().galley(pos2(gx, r.top()), g, p.text);
        let y = r.top() + h.max(19.0) + 2.0;
        let nr = line_at(ui, pos2(x, y), &u.name, font(13.0), p.dim, w);
        let name = ui.interact(nr, ui.id().with(("nm", &u.login, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_cursor(HAND);
        if name.hovered() {
            ui.painter().hline(nr.x_range(), nr.bottom() - 1.0, Stroke::new(1.0, p.dim));
        }
        let lr = line_at(ui, pos2(x, y + 18.0), last, font(13.0), if link { p.link } else { p.dim }, w);
        let more = link && ui.interact(lr, ui.id().with(("lt", &u.login, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_cursor(HAND).clicked();
        (who.clicked() || name.clicked(), more)
    }

    pub fn stream_card(&mut self, ui: &mut Ui, r: Rect, s: &Stream, acts: &mut Vec<Act>) {
        let resp = ui.interact(r, ui.id().with(("live", &s.user.login)), Sense::click()).on_hover_cursor(HAND);
        let pic = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 9.0 / 16.0));
        let h = hover_fade(ui, resp.id, resp.hovered());
        self.picture(ui, pic, &fresh(&s.thumb), 440, 12);
        if h > 0.0 {
            ui.painter().rect_stroke(pic, 12.0, Stroke::new(2.0, self.pal.accent.gamma_multiply(h)), StrokeKind::Outside);
        }
        let b = badge(ui, pic.left_top() + vec2(8.0, 8.0), Align2::LEFT_TOP, if s.rerun { "RERUN" } else { "LIVE" }, if s.rerun { theme::hex(0x555555) } else { LIVE });
        if !self.settings.hide_viewers {
            badge(ui, pic.left_bottom() + vec2(8.0, -8.0), Align2::LEFT_BOTTOM, &viewers(s.viewers), Color32::from_black_alpha(190));
        }
        if h > 0.3 && s.started > 0 {
            let up = (chrono::Utc::now().timestamp() - s.started).max(0) as f64;
            badge(ui, pos2(b.right() + 6.0, pic.top() + 8.0), Align2::LEFT_TOP, &clock(up), Color32::from_black_alpha(190));
        }
        let (who, game) = self.caption(ui, Rect::from_min_max(pos2(r.left(), pic.bottom() + 10.0), r.max), &s.title, &s.user, &s.game, true);
        self.stream_menu(&resp, s, acts);
        if who {
            acts.push(Act::Channel(s.user.login.clone()));
        } else if game {
            acts.push(Act::Category(s.game_slug.clone()));
        } else if resp.clicked() {
            acts.push(Act::Watch(s.clone()));
        }
    }

    pub fn video_card(&mut self, ui: &mut Ui, r: Rect, v: &Video, acts: &mut Vec<Act>) {
        let resp = ui.interact(r, ui.id().with(("vod", &v.id)), Sense::click()).on_hover_cursor(HAND);
        let pic = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 9.0 / 16.0));
        let h = hover_fade(ui, resp.id, resp.hovered());
        self.picture(ui, pic, &v.thumb, 440, 12);
        if h > 0.0 {
            ui.painter().rect_stroke(pic, 12.0, Stroke::new(2.0, self.pal.accent.gamma_multiply(h)), StrokeKind::Outside);
        }
        badge(ui, pic.right_bottom() + vec2(-8.0, -8.0), Align2::RIGHT_BOTTOM, &clock(v.secs), Color32::from_black_alpha(190));
        if v.recording {
            badge(ui, pic.left_top() + vec2(8.0, 8.0), Align2::LEFT_TOP, "STREAMING NOW", LIVE);
        }
        if let Some(w) = self.lib.position(&v.id).filter(|w| w.at > 0.0 && v.secs > 0.0) {
            progress(ui, pic, (w.at / v.secs) as f32, self.pal);
        }
        let last = format!("{} views, {}", short(v.views), ago(v.created));
        let title = if v.game.is_empty() { v.title.clone() } else { format!("{} • {}", v.title, v.game) };
        let u = User { avatar: String::new(), ..v.user.clone() };
        let cap = Rect::from_min_max(pos2(r.left(), pic.bottom() + 10.0), r.max);
        self.plain_caption(ui, cap, &title, &u, &last, acts);
        resp.context_menu(|ui| {
            ui.set_min_width(200.0);
            if ui.button(format!("{}   From the start", icon::REWIND)).clicked() {
                acts.push(Act::Video(v.clone(), Some(0.0)));
            }
            if !v.user.login.is_empty() && ui.button(format!("{}   Open channel", icon::PEOPLE)).clicked() {
                acts.push(Act::Channel(v.user.login.clone()));
            }
            if ui.button(format!("{}   Copy link", icon::LINK)).clicked() {
                acts.push(Act::Copy(format!("https://www.twitch.tv/videos/{}", v.id), "Link copied"));
            }
            if ui.button(format!("{}   Download", icon::DOWNLOAD)).clicked() {
                acts.push(Act::Download(Item::Video(v.clone())));
            }
        });
        if resp.clicked() {
            acts.push(Act::Video(v.clone(), None));
        }
    }

    /// Title, channel and a line of details, without a channel picture.
    fn plain_caption(&mut self, ui: &mut Ui, r: Rect, title: &str, u: &User, last: &str, acts: &mut Vec<Act>) {
        let p = self.pal;
        let g = bidi::galley(ui.painter(), title, bold(14.5), p.text, r.width(), 2);
        let h = g.size().y;
        ui.painter().galley(pos2(bidi::draw_x(&g, r.left(), r.left() + g.size().x), r.top()), g, p.text);
        let nr = line_at(ui, pos2(r.left(), r.top() + h + 2.0), &u.name, font(13.0), p.dim, r.width());
        let name = ui.interact(nr, ui.id().with(("pn", &u.login, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_cursor(HAND);
        if name.hovered() {
            ui.painter().hline(nr.x_range(), nr.bottom() - 1.0, Stroke::new(1.0, p.dim));
        }
        if name.clicked() && !u.login.is_empty() {
            acts.push(Act::Channel(u.login.clone()));
        }
        line_at(ui, pos2(r.left(), r.top() + h + 20.0), last, font(13.0), p.dim, r.width());
    }

    pub fn clip_card(&mut self, ui: &mut Ui, r: Rect, c: &Clip, acts: &mut Vec<Act>) {
        let resp = ui.interact(r, ui.id().with(("clip", &c.slug)), Sense::click()).on_hover_cursor(HAND);
        let pic = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 9.0 / 16.0));
        let h = hover_fade(ui, resp.id, resp.hovered());
        self.picture(ui, pic, &c.thumb, 440, 12);
        if h > 0.0 {
            ui.painter().rect_stroke(pic, 12.0, Stroke::new(2.0, self.pal.accent.gamma_multiply(h)), StrokeKind::Outside);
        }
        badge(ui, pic.right_bottom() + vec2(-8.0, -8.0), Align2::RIGHT_BOTTOM, &clock(c.secs), Color32::from_black_alpha(190));
        let mut last = format!("{} views, {}", short(c.views), ago(c.created));
        if !c.curator.is_empty() {
            last += &format!(", clipped by {}", c.curator);
        }
        let cap = Rect::from_min_max(pos2(r.left(), pic.bottom() + 10.0), r.max);
        self.plain_caption(ui, cap, &c.title, &c.user, &last, acts);
        resp.context_menu(|ui| {
            ui.set_min_width(200.0);
            if let Some((id, at)) = &c.vod {
                if ui.button(format!("{}   Watch the whole broadcast", icon::PLAY)).on_hover_text("From the clipped moment").clicked() {
                    acts.push(Act::Open(tw::Link::Video(id.clone(), *at)));
                }
            }
            if !c.user.login.is_empty() && ui.button(format!("{}   Open channel", icon::PEOPLE)).clicked() {
                acts.push(Act::Channel(c.user.login.clone()));
            }
            if ui.button(format!("{}   Copy link", icon::LINK)).clicked() {
                acts.push(Act::Copy(format!("https://clips.twitch.tv/{}", c.slug), "Link copied"));
            }
            if ui.button(format!("{}   Download", icon::DOWNLOAD)).clicked() {
                acts.push(Act::Download(Item::Clip(c.clone())));
            }
        });
        if resp.clicked() {
            acts.push(Act::Clip(c.clone()));
        }
    }

    fn category_card(&mut self, ui: &mut Ui, r: Rect, c: &Category, acts: &mut Vec<Act>) {
        let p = self.pal;
        let resp = ui.interact(r, ui.id().with(("cat", &c.slug)), Sense::click()).on_hover_cursor(HAND);
        let pic = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 4.0 / 3.0));
        let h = hover_fade(ui, resp.id, resp.hovered());
        self.picture(ui, pic, &c.art, 188, 10);
        if h > 0.0 {
            ui.painter().rect_stroke(pic, 10.0, Stroke::new(2.0, p.accent.gamma_multiply(h)), StrokeKind::Outside);
        }
        line_at(ui, pos2(r.left(), pic.bottom() + 7.0), &c.name, bold(14.0), p.text, r.width());
        if !self.settings.hide_viewers && c.viewers > 0 {
            line_at(ui, pos2(r.left(), pic.bottom() + 26.0), &viewers(c.viewers), font(12.5), p.dim, r.width());
        }
        resp.context_menu(|ui| {
            if self.lib.follows_category(&c.slug) {
                if ui.button(format!("{}   Unfollow", icon::HEART)).clicked() {
                    acts.push(Act::UnfollowCategory(c.slug.clone()));
                }
            } else if ui.button(format!("{}   Follow", icon::HEART)).clicked() {
                acts.push(Act::FollowCategory(Category { viewers: 0, ..c.clone() }));
            }
            if ui.button(bidi::wt(ui, format!("{}   Hide {}", icon::HIDE, c.name))).clicked() {
                acts.push(Act::HideCategory(c.name.clone()));
            }
        });
        if resp.clicked() {
            acts.push(Act::Category(c.slug.clone()));
        }
    }

    /// A box at the end of a row of chips that narrows the list below as you type.
    fn filter_box(&mut self, ui: &mut Ui, hint: &str) {
        let p = self.pal;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let (r, _) = ui.allocate_exact_size(vec2(240.0_f32.min(ui.available_width()), 32.0), Sense::hover());
            let id = Id::new("list-filter");
            let focused = ui.memory(|m| m.has_focus(id));
            ui.painter().rect(r, 16.0, if focused { p.bg } else { p.field }, Stroke::new(1.0, if focused { p.link } else { p.line }), StrokeKind::Inside);
            ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, icon::SEARCH, icon_font(13.0), p.dim);
            let has_text = !self.filter.is_empty();
            let field = Rect::from_min_max(pos2(r.left() + 32.0, r.top()), pos2(r.right() - if has_text { 30.0 } else { 12.0 }, r.bottom()));
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field.shrink2(vec2(2.0, 4.0))));
            bare_field(&mut child);
            let te = bidi::text_edit(&mut child, &mut self.filter, font(14.0), false, "filter", |t| {
                t.id(id).hint_text(hint).frame(egui::Frame::NONE).desired_width(f32::INFINITY).vertical_align(egui::Align::Center)
            });
            if te.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.filter.clear();
            }
            if has_text {
                let cr = Rect::from_center_size(pos2(r.right() - 16.0, r.center().y), vec2(24.0, 24.0));
                if icon_button(ui, cr, icon::CLOSE, 10.0, p, "Clear").clicked() {
                    self.filter.clear();
                }
            }
        });
    }

    /// Whether any of these has what's typed in the filter box.
    fn found(&self, hay: &[&str]) -> bool {
        let q = self.filter.trim().to_lowercase();
        q.is_empty() || hay.iter().any(|h| h.to_lowercase().contains(&q))
    }

    fn found_streams(&self, list: &[Stream]) -> Vec<Stream> {
        list.iter().filter(|s| self.found(&[&s.user.name, &s.user.login, &s.title, &s.game]) || s.tags.iter().any(|t| self.found(&[t]))).cloned().collect()
    }

    fn nothing_found(&mut self, ui: &mut Ui) {
        let p = self.pal;
        centered_note(ui, p, icon::SEARCH, "Nothing matches", &format!("Nothing here has \u{201c}{}\u{201d} in it.", self.filter.trim()));
    }

    fn streams(&mut self, ui: &mut Ui, list: &[Stream], acts: &mut Vec<Act>) {
        let list: Vec<&Stream> = list.iter().filter(|s| self.shows(s)).collect();
        grid(ui, list.len(), 300.0, |w| w * 9.0 / 16.0 + 92.0, |ui, r, i| self.stream_card(ui, r, list[i], acts));
    }

    fn videos(&mut self, ui: &mut Ui, list: &[Video], acts: &mut Vec<Act>) {
        grid(ui, list.len(), 280.0, |w| w * 9.0 / 16.0 + 92.0, |ui, r, i| self.video_card(ui, r, &list[i], acts));
    }

    fn clips(&mut self, ui: &mut Ui, list: &[Clip], acts: &mut Vec<Act>) {
        grid(ui, list.len(), 280.0, |w| w * 9.0 / 16.0 + 92.0, |ui, r, i| self.clip_card(ui, r, &list[i], acts));
    }

    fn categories(&mut self, ui: &mut Ui, list: &[Category], acts: &mut Vec<Act>) {
        let list: Vec<&Category> = list.iter().filter(|c| self.shows_category(c)).collect();
        grid(ui, list.len(), 150.0, |w| w * 4.0 / 3.0 + 60.0, |ui, r, i| self.category_card(ui, r, list[i], acts));
    }

    /// What to show while something loads, or when it failed. True when there's data.
    fn ready<T>(&self, ui: &mut Ui, l: &Load<T>, acts: &mut Vec<Act>) -> bool {
        if l.data.is_some() {
            return true;
        }
        match &l.error {
            Some(e) => {
                centered_note(ui, self.pal, icon::GLOBE, "That didn't load", e);
                ui.add_space(10.0);
                ui.vertical_centered(|ui| {
                    if ui.button("Try again").clicked() {
                        acts.push(Act::Refresh);
                    }
                });
            }
            None => {
                let c = skeleton(ui, self.pal);
                grid(ui, 12, 300.0, |w| w * 9.0 / 16.0 + 92.0, |ui, r, _| skeleton_card(ui, r, c));
            }
        }
        false
    }

    // ------------------------------------------------------------------ pages

    fn home(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, "home", |ui| {
            let live = self.live_follows();
            if !live.is_empty() {
                title(ui, p, "Live now");
                let live: Vec<&Stream> = live.iter().collect();
                grid(ui, live.len(), 300.0, |w| w * 9.0 / 16.0 + 92.0, |ui, r, i| self.stream_card(ui, r, live[i], acts));
            } else if self.lib.follows.is_empty() && !crate::auth::signed_in() {
                self.welcome(ui, acts);
            } else if self.local_live.data.is_some() || self.me.data.is_some() {
                // (once it's known): say so, rather than leave it to be guessed
                let n = self.offline_follows().len();
                ui.label(egui::RichText::new(format!("None of the {n} channel{} you follow {} live right now.", if n == 1 { "" } else { "s" }, if n == 1 { "is" } else { "are" })).font(font(14.5)).color(p.dim));
                ui.add_space(14.0);
            }
            let going: Vec<Watched> = self.lib.watched.iter().filter(|w| w.at > 0.0).take(4).cloned().collect();
            if !going.is_empty() {
                title(ui, p, "Continue watching");
                self.watched_grid(ui, &going, acts);
            }
            if !self.lib.categories.is_empty() {
                title(ui, p, "Your categories");
                // (how many watch, when they're among the most watched)
                let known = self.browse.data.as_ref().map(|b| &b.1);
                let list: Vec<Category> = self
                    .lib
                    .categories
                    .iter()
                    .map(|c| Category { viewers: known.and_then(|k| k.iter().find(|k| k.slug == c.slug)).map_or(0, |k| k.viewers), ..c.clone() })
                    .collect();
                self.category_row(ui, &list, acts);
            }
            title(ui, p, "Popular now");
            let b = std::mem::take(&mut self.browse);
            if self.ready(ui, &b, acts) {
                if let Some((streams, _)) = &b.data {
                    // not again the ones already under Live now
                    let others: Vec<Stream> = streams.iter().filter(|s| !live.iter().any(|l| l.user.login == s.user.login)).cloned().collect();
                    self.streams(ui, &others, acts);
                }
            }
            self.browse = b;
        });
    }

    fn welcome(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        let w = ui.available_width();
        egui::Frame::new().fill(p.surface2).stroke(Stroke::new(1.0, p.line)).corner_radius(14).inner_margin(18).show(ui, |ui| {
            ui.set_width(w - 38.0);
            ui.label(egui::RichText::new("Your channels go here").font(bold(17.0)).color(p.text));
            ui.label(egui::RichText::new("Follow channels in this app with the heart on their page, or sign in to bring the ones you follow on Twitch, your emotes, and chatting.").color(p.dim));
            ui.add_space(8.0);
            self.sign_in_button(ui, acts);
        });
        ui.add_space(18.0);
    }

    fn sign_in_button(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        ui.horizontal(|ui| {
            if self.signing_in {
                ui.spinner();
                ui.label("Reading Firefox's Twitch session…");
            } else if ui.button("Sign in with Firefox").on_hover_text("Uses the Twitch session in Firefox, if you're signed in there").clicked() {
                acts.push(Act::SignIn("firefox"));
            }
        });
    }

    fn browse_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, if self.browse_live { "browse-live" } else { "browse" }, |ui| {
            title(ui, p, "Browse");
            ui.horizontal(|ui| {
                if chip(ui, "Categories", !self.browse_live, p).clicked() {
                    self.browse_live = false;
                }
                if chip(ui, "Live channels", self.browse_live, p).clicked() {
                    self.browse_live = true;
                }
                self.filter_box(ui, if self.browse_live { "Find a channel" } else { "Find a category" });
            });
            ui.add_space(14.0);
            let b = std::mem::take(&mut self.browse);
            if self.ready(ui, &b, acts) {
                if let Some((streams, cats)) = &b.data {
                    if self.browse_live {
                        let list = self.found_streams(streams);
                        self.streams(ui, &list, acts);
                        if list.is_empty() && !streams.is_empty() {
                            self.nothing_found(ui);
                        }
                    } else {
                        let list: Vec<Category> = cats.iter().filter(|c| self.found(&[&c.name])).cloned().collect();
                        self.categories(ui, &list, acts);
                        if list.is_empty() && !cats.is_empty() {
                            self.nothing_found(ui);
                        }
                    }
                }
            }
            self.browse = b;
        });
    }

    fn category_page(&mut self, ui: &mut Ui, s: &mut CategoryState, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, &s.slug.clone(), |ui| {
            if !self.ready(ui, &s.data, acts) {
                return;
            }
            let Some(c) = &s.data.data else { return };
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 128.0), Sense::hover());
            self.picture(ui, Rect::from_min_size(r.min, vec2(96.0, 128.0)), &c.info.art, 188, 10);
            let r = Rect::from_min_max(pos2(r.left(), r.top() - 8.0), r.max);
            let x = r.left() + 116.0;
            line_at(ui, pos2(x, r.top() + 18.0), &c.info.name, bold(28.0), p.text, r.right() - x);
            let mut facts = vec![viewers(c.info.viewers), format!("{} followers", short(c.followers))];
            facts.extend(c.info.tags.iter().cloned());
            line_at(ui, pos2(x, r.top() + 60.0), &facts.join("  •  "), font(14.0), p.dim, r.right() - x);
            let on = self.lib.follows_category(&c.info.slug);
            if self.heart_button(ui, Rect::from_min_size(pos2(x, r.top() + 88.0), vec2(112.0, 34.0)), on, ("cat", &c.info.slug), if on { "Stop following in this app" } else { "Follow in this app: it shows on Home" }) {
                acts.push(if on { Act::UnfollowCategory(c.info.slug.clone()) } else { Act::FollowCategory(Category { viewers: 0, ..c.info.clone() }) });
            }
            ui.add_space(14.0);
            let mut reload = false;
            ui.horizontal(|ui| {
                for (t, label) in [(CategoryTab::Live, "Live channels"), (CategoryTab::Videos, "Popular videos"), (CategoryTab::Clips, "Clips")] {
                    if chip(ui, label, s.tab == t, p).clicked() {
                        s.tab = t;
                    }
                }
                self.filter_box(ui, match s.tab {
                    CategoryTab::Live => "Find a channel",
                    CategoryTab::Videos => "Find a video",
                    CategoryTab::Clips => "Find a clip",
                });
            });
            if s.tab == CategoryTab::Live {
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    for (fewest, label) in [(false, "Most viewers"), (true, "Fewest viewers")] {
                        if chip(ui, label, s.fewest == fewest, p).clicked() && s.fewest != fewest {
                            s.fewest = fewest;
                            reload = true;
                        }
                    }
                    ui.add_space(6.0);
                    reload |= self.language_picker(ui);
                });
            }
            ui.add_space(14.0);
            match s.tab {
                CategoryTab::Clips => {
                    let mut to = None;
                    ui.horizontal(|ui| {
                        for (v, label) in Period::ALL {
                            if chip(ui, label, s.period == v, p).clicked() && s.period != v {
                                to = Some(v);
                            }
                        }
                    });
                    ui.add_space(12.0);
                    // the week's come with the page; other times are asked for
                    let all: Option<&[Clip]> = if s.period == Period::Week { Some(&c.clips) } else if self.ready(ui, &s.clips, acts) { s.clips.data.as_deref() } else { None };
                    if let Some(all) = all {
                        let list: Vec<Clip> = all.iter().filter(|k| self.found(&[&k.title, &k.user.name, &k.user.login])).cloned().collect();
                        self.clips(ui, &list, acts);
                        if all.is_empty() {
                            centered_note(ui, p, icon::CAMERA, "No clips", "Nobody clipped this category in that time.");
                        } else if list.is_empty() {
                            self.nothing_found(ui);
                        }
                    }
                    if let Some(v) = to {
                        s.period = v;
                        s.clips = Load::default();
                    }
                }
                CategoryTab::Videos => {
                    let list: Vec<Video> = c.videos.iter().filter(|v| self.found(&[&v.title, &v.user.name, &v.user.login])).cloned().collect();
                    self.videos(ui, &list, acts);
                    if c.videos.is_empty() {
                        centered_note(ui, p, icon::PLAY, "No videos", "Nobody's videos of this category were watched this week.");
                    } else if list.is_empty() {
                        self.nothing_found(ui);
                    }
                }
                CategoryTab::Live => {
                    let list = self.found_streams(&c.streams);
                    self.streams(ui, &list, acts);
                    if c.streams.is_empty() {
                        let why = if self.settings.stream_lang.is_empty() { "No channel is streaming this category now." } else { "No channel in this language is streaming this category now." };
                    centered_note(ui, p, icon::PLAY, "Nobody's live", why);
                    } else if list.is_empty() {
                        self.nothing_found(ui);
                    }
                }
            }
            if reload {
                // the page stays as it is until the new list comes
                s.data.at = None;
            }
        });
    }

    /// Live channels with a tag.
    fn tag_page(&mut self, ui: &mut Ui, s: &mut TagState, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, &format!("tag {}", s.tag), |ui| {
            title(ui, p, &s.tag);
            let mut reload = false;
            ui.horizontal(|ui| {
                reload = self.language_picker(ui);
                self.filter_box(ui, "Find a channel");
            });
            ui.add_space(14.0);
            if self.ready(ui, &s.data, acts) {
                let all = s.data.data.as_deref().unwrap_or(&[]);
                let list = self.found_streams(all);
                self.streams(ui, &list, acts);
                if all.is_empty() {
                    centered_note(ui, p, icon::PLAY, "Nobody's live", "No channel with this tag is streaming now.");
                } else if list.is_empty() {
                    self.nothing_found(ui);
                }
            }
            if reload {
                s.data.at = None;
            }
        });
    }

    /// Which language the channels on category and tag pages speak. True when it changed.
    fn language_picker(&mut self, ui: &mut Ui) -> bool {
        let before = self.settings.stream_lang.clone();
        let name = tw::LANGUAGES.iter().find(|l| l.0 == before).map_or("Any language", |l| l.1);
        egui::ComboBox::from_id_salt("stream-lang").selected_text(name).height(400.0).show_ui(ui, |ui| {
            for (code, label) in tw::LANGUAGES {
                ui.selectable_value(&mut self.settings.stream_lang, code.to_string(), label);
            }
        });
        let changed = self.settings.stream_lang != before;
        self.settings_dirty |= changed;
        changed
    }

    /// One row of categories, as many as fit; the rest come on Browse.
    fn category_row(&mut self, ui: &mut Ui, list: &[Category], acts: &mut Vec<Act>) {
        let w = ui.available_width();
        let n = ((w + 16.0) / 136.0).floor().max(1.0) as usize;
        let (r, _) = ui.allocate_exact_size(vec2(w, 120.0 * 4.0 / 3.0 + 60.0), Sense::hover());
        for (i, c) in list.iter().take(n).enumerate() {
            self.category_card(ui, Rect::from_min_size(r.min + vec2(i as f32 * 136.0, 0.0), vec2(120.0, r.height())), c, acts);
        }
        ui.add_space(8.0);
    }

    /// A Follow / Following button with a heart. True when clicked.
    fn heart_button(&mut self, ui: &mut Ui, r: Rect, on: bool, salt: impl std::hash::Hash + std::fmt::Debug, tip: &str) -> bool {
        let p = self.pal;
        let resp = ui.interact(r, ui.id().with(("heart", salt)), Sense::click()).on_hover_cursor(HAND);
        let h = hover_fade(ui, resp.id, resp.hovered());
        let (bg, fg) = if on { (lerp_color(p.surface, p.line, h), p.text) } else { (lerp_color(p.accent, Color32::WHITE, 0.12 * h), Color32::WHITE) };
        ui.painter().rect_filled(r, r.height() / 2.0, bg);
        let label = if on { "Following" } else { "Follow" };
        let w = text_w(ui, label, bold(13.5)) + 20.0;
        ui.painter().text(pos2(r.center().x - w / 2.0 + 6.0, r.center().y + 0.5), Align2::CENTER_CENTER, if on { icon::HEART_ON } else { icon::HEART }, icon_font(13.0), if on { p.accent } else { fg });
        ui.painter().text(pos2(r.center().x - w / 2.0 + 20.0, r.center().y), Align2::LEFT_CENTER, label, bold(13.5), fg);
        resp.on_hover_text(tip).clicked()
    }

    fn search_page(&mut self, ui: &mut Ui, s: &mut SearchState, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, &s.query.clone(), |ui| {
            if !self.ready(ui, &s.data, acts) {
                return;
            }
            let Some(found) = &s.data.data else { return };
            if found.channels.is_empty() && found.categories.is_empty() {
                centered_note(ui, p, icon::SEARCH, "Nothing found", &format!("Twitch has nothing for \"{}\".", s.query));
                return;
            }
            if !found.categories.is_empty() {
                title(ui, p, "Categories");
                self.category_row(ui, &found.categories, acts);
            }
            title(ui, p, "Channels");
            for (u, followers, live) in &found.channels {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::click());
                let resp = resp.on_hover_cursor(HAND);
                if !ui.is_rect_visible(r) {
                    continue;
                }
                let h = hover_fade(ui, resp.id, resp.hovered());
                ui.painter().rect_filled(r.expand2(vec2(8.0, 0.0)), 12.0, p.hover.gamma_multiply(h));
                let mut x = r.left();
                if let Some(l) = live {
                    let pic = Rect::from_min_size(pos2(x, r.top() + 6.0), vec2(128.0, 72.0));
                    self.picture(ui, pic, &fresh(&l.thumb), 440, 8);
                    badge(ui, pic.left_top() + vec2(5.0, 5.0), Align2::LEFT_TOP, "LIVE", LIVE);
                    x = pic.right() + 14.0;
                } else {
                    self.avatar(ui, Rect::from_center_size(pos2(x + 64.0, r.center().y), vec2(60.0, 60.0)), u);
                    x += 142.0;
                }
                let w = r.right() - x - 120.0;
                line_at(ui, pos2(x, r.top() + 12.0), &u.name, bold(16.0), p.text, w);
                match live {
                    Some(l) => {
                        line_at(ui, pos2(x, r.top() + 35.0), &l.title, font(13.5), p.text, w);
                        line_at(ui, pos2(x, r.top() + 55.0), &format!("{}  •  {}", l.game, viewers(l.viewers)), font(13.0), p.dim, w);
                    }
                    None => {
                        line_at(ui, pos2(x, r.top() + 36.0), &format!("Offline  •  {} followers", short(*followers)), font(13.0), p.dim, w);
                    }
                }
                self.follow_button(ui, Rect::from_center_size(pos2(r.right() - 56.0, r.center().y), vec2(106.0, 34.0)), u, true, acts);
                if resp.clicked() {
                    acts.push(match live {
                        Some(l) => Act::Watch(l.clone()),
                        None => Act::Channel(u.login.clone()),
                    });
                }
            }
        });
    }

    /// Follows in this app; channels followed on Twitch say so (Twitch only lets its own site
    /// change those).
    /// `quiet`: one of many in a list, so not in the accent color.
    pub fn follow_button(&mut self, ui: &mut Ui, r: Rect, u: &User, quiet: bool, acts: &mut Vec<Act>) {
        let p = self.pal;
        let on_twitch = self.account_follows(&u.login);
        let here = self.lib.follows(&u.login);
        let resp = ui.interact(r, ui.id().with(("follow", &u.login, r.min.y as i32)), Sense::click());
        let h = hover_fade(ui, resp.id, resp.hovered());
        let on = on_twitch || here;
        let (bg, fg) = if on || quiet { (lerp_color(p.surface, p.line, h), p.text) } else { (lerp_color(p.accent, Color32::WHITE, 0.12 * h), Color32::WHITE) };
        ui.painter().rect_filled(r, r.height() / 2.0, bg);
        let label = if on { "Following" } else { "Follow" };
        let w = text_w(ui, label, bold(13.5)) + 20.0;
        ui.painter().text(pos2(r.center().x - w / 2.0 + 6.0, r.center().y + 0.5), Align2::CENTER_CENTER, if on { icon::HEART_ON } else { icon::HEART }, icon_font(13.0), if on { p.accent } else { fg });
        ui.painter().text(pos2(r.center().x - w / 2.0 + 20.0, r.center().y), Align2::LEFT_CENTER, label, bold(13.5), fg);
        let tip = if on_twitch { "Followed on Twitch. Opens its page in your browser to change that." } else if here { "Stop following in this app" } else { "Follow in this app (your Twitch account isn't changed)" };
        if resp.on_hover_text(tip).clicked() {
            acts.push(if on_twitch {
                Act::Browser(format!("https://www.twitch.tv/{}", u.login))
            } else if here {
                Act::Unfollow(u.login.clone())
            } else {
                Act::Follow(u.clone())
            });
        }
    }

    fn channel_page(&mut self, ui: &mut Ui, s: &mut ChannelState, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, &s.login.clone(), |ui| {
            if !self.ready(ui, &s.data, acts) {
                return;
            }
            let Some(c) = &s.data.data else { return };
            if !c.banner.is_empty() {
                let w = ui.available_width();
                let (r, _) = ui.allocate_exact_size(vec2(w, (w * 0.16).clamp(90.0, 200.0)), Sense::hover());
                self.picture(ui, r, &c.banner, 1200, 14);
                ui.add_space(8.0);
            }
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
            let ar = Rect::from_min_size(r.min + vec2(2.0, 8.0), vec2(80.0, 80.0));
            self.avatar(ui, ar, &c.user);
            if c.live.is_some() {
                ui.painter().circle_stroke(ar.center(), 43.0, Stroke::new(3.0, LIVE));
            }
            let x = ar.right() + 18.0;
            let nr = line_at(ui, pos2(x, r.top() + 14.0), &c.user.name, bold(26.0), p.text, r.right() - x - 130.0);
            if c.partner {
                ui.painter().text(pos2(nr.right() + 8.0, nr.center().y + 2.0), Align2::LEFT_CENTER, icon::CHECK, icon_font(13.0), p.accent);
            }
            let state = match &c.live {
                Some(l) => format!("Live with {}", viewers(l.viewers)),
                None if c.last_live > 0 => format!("Last live {}", ago(c.last_live)),
                None => "Offline".into(),
            };
            let soon = c.schedule.iter().find(|g| g.start > chrono::Utc::now().timestamp());
            let state = match soon.filter(|_| c.live.is_none()) {
                Some(g) => format!("{state}  •  next stream {}", when(g.start)),
                None => state,
            };
            line_at(ui, pos2(x, r.top() + 52.0), &format!("{} followers  •  {state}", short(c.followers)), font(14.0), p.dim, r.right() - x - 130.0);
            self.follow_button(ui, Rect::from_center_size(pos2(r.right() - 58.0, r.center().y), vec2(112.0, 36.0)), &c.user, false, acts);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for (t, label) in [(ChannelTab::Home, "Home"), (ChannelTab::Videos, "Videos"), (ChannelTab::Clips, "Clips"), (ChannelTab::Schedule, "Schedule"), (ChannelTab::About, "About")] {
                    if t == ChannelTab::Schedule && c.schedule.is_empty() {
                        continue;
                    }
                    if chip(ui, label, s.tab == t, p).clicked() {
                        s.tab = t;
                    }
                }
            });
            ui.add_space(14.0);
            match s.tab {
                ChannelTab::Home => {
                    if let Some(l) = &c.live {
                        let mut l = l.clone();
                        l.user = c.user.clone();
                        title(ui, p, "Live now");
                        let w = 420.0f32.min(ui.available_width());
                        let (r, _) = ui.allocate_exact_size(vec2(w, w * 9.0 / 16.0 + 92.0), Sense::hover());
                        self.stream_card(ui, r, &l, acts);
                    }
                    let cols = columns(ui.available_width(), 280.0).0;
                    if !c.videos.is_empty() {
                        title(ui, p, "Recent broadcasts");
                        self.videos(ui, &c.videos[..c.videos.len().min(cols * 2)], acts);
                    }
                    if let Some(clips) = s.clips.data.as_ref().filter(|v| !v.is_empty()) {
                        title(ui, p, "Popular clips this week");
                        self.clips(ui, &clips[..clips.len().min(cols * 2)], acts);
                    }
                    if c.live.is_none() && c.videos.is_empty() && s.clips.data.as_ref().is_some_and(Vec::is_empty) {
                        centered_note(ui, p, icon::PLAY, "Nothing to watch right now", "This channel keeps no recordings. Follow it to see when it's live.");
                    }
                }
                ChannelTab::Videos => {
                    let none = c.videos.is_empty() && c.highlights.is_empty() && c.uploads.is_empty();
                    if none {
                        centered_note(ui, p, icon::PLAY, "No videos", "This channel keeps no recordings of its streams.");
                    } else {
                        ui.horizontal(|ui| {
                            for (popular, label) in [(false, "Newest"), (true, "Most viewed")] {
                                if chip(ui, label, s.popular == popular, p).clicked() {
                                    s.popular = popular;
                                }
                            }
                        });
                        ui.add_space(12.0);
                    }
                    if s.popular && !none {
                        if self.ready(ui, &s.popular_list, acts) {
                            self.videos(ui, s.popular_list.data.as_deref().unwrap_or(&[]), acts);
                        }
                    } else {
                        for (name, list) in [("Broadcasts", &c.videos), ("Highlights", &c.highlights), ("Uploads", &c.uploads)] {
                            if !list.is_empty() {
                                title(ui, p, name);
                                self.videos(ui, list, acts);
                            }
                        }
                    }
                }
                ChannelTab::Schedule => self.schedule(ui, c, acts),
                ChannelTab::Clips => {
                    let mut to = None;
                    ui.horizontal(|ui| {
                        for (v, label) in Period::ALL {
                            if chip(ui, label, s.period == v, p).clicked() && s.period != v {
                                to = Some(v);
                            }
                        }
                    });
                    ui.add_space(12.0);
                    if self.ready(ui, &s.clips, acts) {
                        let list = s.clips.data.as_deref().unwrap_or(&[]);
                        if list.is_empty() {
                            centered_note(ui, p, icon::CAMERA, "No clips", "Nobody clipped this channel in that time.");
                        }
                        self.clips(ui, list, acts);
                    }
                    if let Some(v) = to {
                        s.period = v;
                        s.clips = Load::default();
                    }
                }
                ChannelTab::About => self.about(ui, c, acts),
            }
        });
    }

    /// The streams to come, one row each.
    fn schedule(&mut self, ui: &mut Ui, c: &tw::Channel, acts: &mut Vec<Act>) {
        let p = self.pal;
        let now = chrono::Utc::now().timestamp();
        let w = ui.available_width().min(760.0);
        for (i, g) in c.schedule.iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(vec2(w, 64.0), Sense::hover());
            if i > 0 {
                ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, p.line));
            }
            let local = |t: i64| chrono::DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&chrono::Local));
            let Some(start) = local(g.start) else { continue };
            let on_now = g.start <= now;
            ui.painter().text(pos2(r.left(), r.top() + 20.0), Align2::LEFT_CENTER, start.format("%a").to_string().to_uppercase(), bold(12.5), if on_now { LIVE } else { p.accent });
            ui.painter().text(pos2(r.left(), r.top() + 42.0), Align2::LEFT_CENTER, start.format("%b %-d").to_string(), bold(15.0), p.text);
            let x = r.left() + 90.0;
            let mut hours = start.format("%H:%M").to_string();
            if let Some(end) = local(g.end).filter(|_| g.end > 0) {
                hours += &format!(" – {}", end.format("%H:%M"));
            }
            if on_now {
                hours += if c.live.is_some() { "  •  live now" } else { "  •  should be on now" };
            }
            let title = if g.title.is_empty() { "Stream" } else { &g.title };
            line_at(ui, pos2(x, r.top() + 12.0), title, bold(15.0), p.text, r.right() - x);
            let hr = line_at(ui, pos2(x, r.top() + 36.0), &hours, font(13.5), p.dim, r.right() - x);
            if !g.game.is_empty() {
                let gx = hr.right() + 8.0;
                let gr = line_at(ui, pos2(gx, r.top() + 36.0), &format!("•  {}", g.game), font(13.5), p.link, r.right() - gx);
                let resp = ui.interact(gr, ui.id().with(("seg", i)), Sense::click()).on_hover_cursor(HAND);
                if resp.clicked() && !g.game_slug.is_empty() {
                    acts.push(Act::Category(g.game_slug.clone()));
                }
            }
        }
        ui.add_space(8.0);
        line_at(ui, ui.cursor().min, "Times are in your time zone.", font(12.5), p.dim, w);
        ui.add_space(24.0);
    }

    /// The channel's description, links and panels.
    pub fn about(&mut self, ui: &mut Ui, c: &tw::Channel, acts: &mut Vec<Act>) {
        let p = self.pal;
        if !c.desc.is_empty() {
            bidi_label(ui, &c.desc, font(14.5), p.text, ui.available_width().min(760.0), 40);
            ui.add_space(8.0);
        }
        if !c.socials.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (name, url) in &c.socials {
                    let label = bidi::wt(ui, format!("{}  {}", icon::LINK, if name.is_empty() { url } else { name }));
                    if ui.button(label).on_hover_text(url).clicked() {
                        open_link(url, acts);
                    }
                }
            });
            ui.add_space(12.0);
        }
        // panels, in columns that fill up evenly
        let (cols, w) = columns(ui.available_width(), 300.0);
        let w = w.min(340.0);
        let start = ui.cursor().min;
        let mut ys = vec![0.0f32; cols];
        for panel in &c.panels {
            let i = (0..cols).min_by(|a, b| ys[*a].total_cmp(&ys[*b])).unwrap_or(0);
            let at = start + vec2(i as f32 * (w + 20.0), ys[i]);
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(at, vec2(w, 4000.0))).id_salt(("panel", i, ys[i] as i32)));
            child.set_width(w);
            if !panel.title.is_empty() {
                bidi_label(&mut child, &panel.title, bold(16.0), p.text, w, 3);
            }
            if !panel.image.is_empty() {
                let ratio = self.images.get(&panel.image, 340).map_or(3.2, |t| t.size_vec2().x / t.size_vec2().y.max(1.0));
                let (r, resp) = child.allocate_exact_size(vec2(w, (w / ratio).min(700.0)), Sense::click());
                self.picture(&child, r, &panel.image, 340, 6);
                if !panel.link.is_empty() {
                    if resp.hovered() {
                        child.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.on_hover_text(&panel.link).clicked() {
                        open_link(&panel.link, acts);
                    }
                }
            }
            if !panel.text.is_empty() {
                // (Markdown links show their text)
                bidi_label(&mut child, &plain_markdown(&panel.text), font(13.5), p.dim, w, 40);
            }
            ys[i] += child.min_rect().height() + 22.0;
        }
        ui.allocate_space(vec2(1.0, ys.iter().copied().fold(0.0, f32::max)));
    }

    fn watched_grid(&mut self, ui: &mut Ui, list: &[Watched], acts: &mut Vec<Act>) {
        let p = self.pal;
        grid(ui, list.len(), 280.0, |w| w * 9.0 / 16.0 + 74.0, |ui, r, i| {
            let w = &list[i];
            let resp = ui.interact(r, ui.id().with(("seen", &w.id)), Sense::click()).on_hover_cursor(HAND);
            let pic = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 9.0 / 16.0));
            let h = hover_fade(ui, resp.id, resp.hovered());
            self.picture(ui, pic, &w.thumb, 440, 12);
            if h > 0.0 {
                ui.painter().rect_stroke(pic, 12.0, Stroke::new(2.0, p.accent.gamma_multiply(h)), StrokeKind::Outside);
            }
            let left = if w.at > 0.0 { format!("{} left", clock(w.secs - w.at)) } else { "Watched".into() };
            badge(ui, pic.right_bottom() + vec2(-8.0, -8.0), Align2::RIGHT_BOTTOM, &left, Color32::from_black_alpha(190));
            progress(ui, pic, if w.at > 0.0 && w.secs > 0.0 { (w.at / w.secs) as f32 } else { 1.0 }, p);
            line_at(ui, pos2(r.left(), pic.bottom() + 9.0), &w.title, bold(14.5), p.text, r.width());
            line_at(ui, pos2(r.left(), pic.bottom() + 30.0), &format!("{}  •  watched {}", bidi::isolate(&w.user.name), ago(w.when)), font(13.0), p.dim, r.width());
            resp.context_menu(|ui| {
                if ui.button(format!("{}   Download", icon::DOWNLOAD)).clicked() {
                    acts.push(Act::Download(Item::Video(Video { id: w.id.clone(), user: w.user.clone(), title: w.title.clone(), secs: w.secs, ..Default::default() })));
                }
                if ui.button(format!("{}   Copy link", icon::LINK)).clicked() {
                    acts.push(Act::Copy(format!("https://www.twitch.tv/videos/{}", w.id), "Link copied"));
                }
                if ui.button(format!("{}   Remove from the list", icon::DELETE)).clicked() {
                    acts.push(Act::ForgetWatched(w.id.clone()));
                }
            });
            if resp.clicked() {
                acts.push(Act::Open(tw::Link::Video(w.id.clone(), w.at)));
            }
        });
    }

    fn history_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        page(ui, "history", |ui| {
            let list = self.lib.watched.clone();
            let row = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 0.0));
            title(ui, p, "Continue watching");
            if !list.is_empty() {
                let w = text_w(ui, "Clear all", bold(14.0)) + 28.0;
                let r = Rect::from_min_size(pos2(row.right() - w, row.top() + 2.0), vec2(w, 32.0));
                if pill(ui, r, "Clear all", false, p).on_hover_cursor(HAND).on_hover_text("Empties the list. You can undo it.").clicked() {
                    acts.push(Act::ForgetAllWatched);
                }
            }
            if list.is_empty() {
                centered_note(ui, p, icon::HISTORY, "Nothing here yet", "Broadcasts you start watching show up here, and go on where you left off.");
            }
            self.watched_grid(ui, &list, acts);
        });
    }

    // ------------------------------------------------------------------ settings

    fn settings_page(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        let before = self.settings.clone();
        const SECTIONS: [&str; 6] = ["Player", "Chat", "Emotes", "Ads and hiding", "Look", "Account"];
        page(ui, &format!("settings{}", self.settings_section), |ui| {
            let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
            ui.painter().text(hr.left_center(), Align2::LEFT_CENTER, "Settings", bold(20.0), p.text);
            if pill(ui, Rect::from_min_size(pos2(hr.right() - 176.0, hr.top() + 1.0), vec2(176.0, 36.0)), "Keyboard shortcuts", false, p).on_hover_text("?").clicked() {
                acts.push(Act::Shortcuts);
            }
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for (i, label) in SECTIONS.iter().enumerate() {
                    if chip(ui, label, self.settings_section == i, p).clicked() {
                        self.settings_section = i;
                    }
                }
            });
            ui.add_space(16.0);
            let s = &mut self.settings;
            match self.settings_section {
                0 => {
                    row(ui, p, "Quality", "The tallest picture to play. Best follows the stream.", |ui| {
                        egui::ComboBox::from_id_salt("q").selected_text(quality_label(s.quality)).show_ui(ui, |ui| {
                            for q in [0, 1080, 720, 480, 360, 160, 1] {
                                ui.selectable_value(&mut s.quality, q, quality_label(q));
                            }
                        });
                    });
                    switch(ui, p, &mut s.low_latency, "Low latency", "Stay as close to the broadcast as Twitch allows. Turn it off if the stream stutters.");
                    switch(ui, p, &mut s.hwdec, "Hardware decoding", "Let the graphics card do the work. Applies to the next video.");
                    switch(ui, p, &mut s.compressor, "Audio compressor", "Evens out loud and quiet. Also a button on the player.");
                    switch(ui, p, &mut s.miniplayer, "Mini player", "Keep playing in the corner when you leave the stream's page.");
                    switch(ui, p, &mut s.wheel_volume, "Wheel changes the volume", "Over the video. Off: it scrolls the page.");
                    switch(ui, p, &mut s.stats, "Stream details", "Uptime and how far behind the broadcast you are.");
                    let dir = s.downloads().display().to_string();
                    row(ui, p, "Download folder", &dir, |ui| {
                        if ui.button("Choose…").clicked() {
                            acts.push(Act::PickFolder);
                        }
                        if !s.download_dir.is_empty() && ui.button("Reset").on_hover_text("Back to your Downloads folder").clicked() {
                            s.download_dir.clear();
                        }
                    });
                }
                1 => {
                    sub(ui, p, "How it looks");
                    slider(ui, p, "Text size in chat", &mut s.chat_font, 11.0..=20.0);
                    switch(ui, p, &mut s.timestamps, "Times in chat", "");
                    switch(ui, p, &mut s.badges, "Badges in chat", "");
                    switch(ui, p, &mut s.bttv_badges, "BetterTTV badges", "");
                    switch(ui, p, &mut s.ffz_badges, "FrankerFaceZ badges", "Supporters and bots, and channels' own moderator and VIP badges.");
                    switch(ui, p, &mut s.readable_names, "Readable name colors", "Too dark or too bright ones are adjusted.");
                    switch(ui, p, &mut s.split_chat, "Split chat", "Every other message has a shade.");
                    switch(ui, p, &mut s.smooth_chat, "Smooth chat", "New messages slide in.");
                    switch(ui, p, &mut s.chat_left, "Chat on the left", "");
                    sub(ui, p, "Messages");
                    switch(ui, p, &mut s.notices, "Subscriptions and raids in chat", "");
                    switch(ui, p, &mut s.first_messages, "Mark first messages", "From people who never chatted there before.");
                    list_editor(ui, p, &mut self.drafts, "hl", "Highlight words", "Messages with them stand out. Your own name always does.", &mut s.highlight);
                    row(ui, p, "Deleted messages", "What happens to messages moderators remove.", |ui| {
                        let name = |d| match d {
                            Deleted::Dim => "Keep, dimmed",
                            Deleted::Strike => "Say it was deleted",
                            Deleted::Hide => "Remove",
                        };
                        egui::ComboBox::from_id_salt("del").selected_text(name(s.deleted)).show_ui(ui, |ui| {
                            for d in [Deleted::Dim, Deleted::Strike, Deleted::Hide] {
                                ui.selectable_value(&mut s.deleted, d, name(d));
                            }
                        });
                    });
                    switch(ui, p, &mut s.hide_bots, "Hide bots", "Nightbot, StreamElements and the channel's own.");
                    list_editor(ui, p, &mut self.drafts, "bl", "Blocked words", "Messages with them don't show.", &mut s.blocked_words);
                    list_editor(ui, p, &mut self.drafts, "ig", "Ignored people", "By the name in their link.", &mut s.ignored);
                    sub(ui, p, "You");
                    switch(ui, p, &mut s.anon_chat, "Anonymous chat", "Read chat without appearing in it, even when signed in.");
                }
                2 => {
                    switch(ui, p, &mut s.bttv_emotes, "BetterTTV emotes", "Global, channel and shared emotes, animated ones too.");
                    switch(ui, p, &mut s.ffz_emotes, "FrankerFaceZ emotes", "Global and channel emotes.");
                    switch(ui, p, &mut s.seventv, "7TV emotes", "Many channels use them: without it, those show as words.");
                    slider(ui, p, "Emote size", &mut s.emote_size, 20.0..=48.0);
                    row(ui, p, "Animated emotes", "", |ui| {
                        let name = |a| match a {
                            Animate::Always => "Always move",
                            Animate::Hover => "Move under the pointer",
                            Animate::Never => "Never move",
                        };
                        egui::ComboBox::from_id_salt("anim").selected_text(name(s.animate)).show_ui(ui, |ui| {
                            for a in [Animate::Always, Animate::Hover, Animate::Never] {
                                ui.selectable_value(&mut s.animate, a, name(a));
                            }
                        });
                    });
                    switch(ui, p, &mut s.completion, "Emote completion", "Tab completes emotes and names; a colon opens a menu.");
                    switch(ui, p, &mut s.bttv_modifiers, "BetterTTV modifiers", "w! wide, h! and v! flipped, l! and r! turned, c! cursed, p! party, s! shaking, z! no space: before an emote.");
                    switch(ui, p, &mut s.ffz_effects, "FrankerFaceZ effects", "ffzX, ffzY, ffzW, ffzCursed and the subwoofer ones (ffzSpin, ffzRainbow, ffzBounce…) after an emote.");
                }
                ADS => {
                    switch(ui, p, &mut s.block_ads, "Block video ads", "Ads are cut out of the stream. During a break the same moments come from another copy of it; when every copy has ads, the picture waits until they end.");
                    row(ui, p, "Ad breaks blocked", "", |ui| {
                        ui.label(egui::RichText::new(s.ads_blocked.to_string()).font(bold(17.0)).color(p.accent));
                    });
                    ui.label(egui::RichText::new("Banners, trackers and Twitch's own promotions never load: the app doesn't ask for them.").color(p.dim));
                    ui.add_space(14.0);
                    switch(ui, p, &mut s.hide_reruns, "Hide reruns", "Streams that replay an old broadcast.");
                    list_editor(ui, p, &mut self.drafts, "hidden-ch", "Hidden channels", "By the name in their link.", &mut s.hidden_channels);
                    list_editor(ui, p, &mut self.drafts, "hidden-cat", "Hidden categories", "Their channels are hidden too.", &mut s.hidden_categories);
                }
                4 => {
                    let mut t = s.theme;
                    row(ui, p, "Theme", "", |ui| {
                        for (v, label) in [(ThemePref::Dark, "Dark"), (ThemePref::Light, "Light"), (ThemePref::System, "Like Windows")] {
                            ui.selectable_value(&mut t, v, label);
                        }
                    });
                    if t != s.theme {
                        acts.push(Act::Theme(t));
                    }
                    switch(ui, p, &mut s.ambient, "Ambient light", "The video's colors glow around the player.");
                    switch(ui, p, &mut s.hide_viewers, "Hide viewer counts", "");
                }
                _ => self.account_section(ui, acts),
            }
        });
        self.settings_changed(&before, acts);
    }

    fn account_section(&mut self, ui: &mut Ui, acts: &mut Vec<Act>) {
        let p = self.pal;
        if crate::auth::signed_in() {
            let name = self.me.data.as_ref().map(|m| m.user.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(crate::auth::login);
            row(ui, p, &format!("Signed in as {name}"), "The channels you follow, your emotes, and chatting.", |ui| {
                if ui.button("Sign out").clicked() {
                    acts.push(Act::SignOut);
                }
            });
        } else {
            ui.label(egui::RichText::new("Sign in for the channels you follow on Twitch, your emotes, and chatting. Everything else works without it.").color(p.text));
            ui.add_space(8.0);
            self.sign_in_button(ui, acts);
        }
        ui.add_space(14.0);
        let n = self.lib.searches.len();
        row(ui, p, "Recent searches", &if n == 0 { "None kept.".to_string() } else { format!("{n} kept, for the suggestions under the search box.") }, |ui| {
            if ui.add_enabled(n > 0, egui::Button::new("Clear")).clicked() {
                acts.push(Act::ForgetSearches);
            }
        });
        ui.add_space(14.0);
        ui.label(egui::RichText::new("The session is copied from Firefox, stays on this PC, and is only sent to Twitch. Following, channel points and subscribing stay on twitch.tv: it doesn't let other apps do those.").color(p.dim));
    }

    /// Puts changed settings to work.
    fn settings_changed(&mut self, before: &crate::store::Settings, acts: &mut Vec<Act>) {
        if *before == self.settings {
            return;
        }
        self.settings_dirty = true;
        let s = &self.settings;
        if s.compressor != before.compressor {
            if let Some(pl) = &self.player {
                pl.compressor(s.compressor);
            }
        }
        if (s.quality, s.low_latency, s.block_ads) != (before.quality, before.low_latency, before.block_ads) && self.now.is_some() {
            acts.push(Act::Reload);
        }
        if s.anon_chat != before.anon_chat && self.chat.as_ref().is_some_and(crate::chat::Chat::is_live) {
            self.open_chat();
        }
    }
}

// ------------------------------------------------------------------ helpers

/// A live preview's address, asked for again every few minutes (it changes behind its URL).
/// When a scheduled stream starts, said the short way: "today at 19:00", "Fri at 19:00".
fn when(t: i64) -> String {
    use chrono::{Datelike, Local};
    let Some(at) = chrono::DateTime::from_timestamp(t, 0).map(|d| d.with_timezone(&Local)) else { return String::new() };
    let today = Local::now().date_naive();
    let days = (at.date_naive() - today).num_days();
    let hm = at.format("%H:%M");
    match days {
        ..=0 => format!("today at {hm}"),
        1 => format!("tomorrow at {hm}"),
        2..=6 => format!("{} at {hm}", at.format("%a")),
        _ if at.year() == today.year() => at.format("%b %-d").to_string(),
        _ => at.format("%b %-d, %Y").to_string(),
    }
}

pub fn fresh(thumb: &str) -> String {
    if thumb.contains("previews-ttv") { format!("{thumb}#{}", chrono::Utc::now().timestamp() / 240) } else { thumb.to_string() }
}

/// Opens a link: Twitch's in the app, others in the browser.
pub fn open_link(url: &str, acts: &mut Vec<Act>) {
    match tw::parse_link(url) {
        Some(l) => acts.push(Act::Open(l)),
        None => acts.push(Act::Browser(url.to_string())),
    }
}

/// "[text](link)" as "text (link)", without the other marks.
fn plain_markdown(t: &str) -> String {
    let mut out = String::new();
    let mut rest = t;
    while let Some(i) = rest.find("](") {
        let (Some(a), Some(b)) = (rest[..i].rfind('['), rest[i + 2..].find(')')) else {
            out.push_str(&rest[..i + 2]);
            rest = &rest[i + 2..];
            continue;
        };
        out.push_str(&rest[..a]);
        let (text, link) = (&rest[a + 1..i], &rest[i + 2..i + 2 + b]);
        if text.contains(link) || link.contains(text) { out.push_str(link) } else { out.push_str(&format!("{text} ({link})")) }
        rest = &rest[i + 3 + b..];
    }
    out.push_str(rest);
    out.replace("**", "").replace("\r\n", "\n").trim().to_string()
}

pub fn page(ui: &mut Ui, salt: &str, f: impl FnOnce(&mut Ui)) {
    let to_top = ui.data_mut(|d| d.remove_temp::<bool>(Id::new("scroll-top"))).unwrap_or(false);
    egui::ScrollArea::vertical().id_salt(salt).auto_shrink([false, false]).show(ui, |ui| {
        if to_top {
            ui.scroll_to_rect(Rect::from_min_size(ui.min_rect().min, vec2(1.0, 1.0)), Some(egui::Align::TOP));
        }
        ui.horizontal(|ui| {
            ui.add_space(28.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 28.0);
                ui.add_space(14.0);
                f(ui);
                ui.add_space(30.0);
            });
        });
    });
}

fn title(ui: &mut Ui, p: Pal, t: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(t).font(bold(20.0)).color(p.text));
    ui.add_space(6.0);
}

/// How many columns at least `min_w` wide fit, and how wide they get.
fn columns(w: f32, min_w: f32) -> (usize, f32) {
    let n = ((w + 20.0) / (min_w + 20.0)).floor().max(1.0);
    (n as usize, (w - 20.0 * (n - 1.0)) / n)
}

/// Cards in columns; only the ones in view are drawn.
fn grid(ui: &mut Ui, n: usize, min_w: f32, height: impl Fn(f32) -> f32, mut draw: impl FnMut(&mut Ui, Rect, usize)) {
    let (cols, w) = columns(ui.available_width(), min_w);
    let h = height(w);
    for row in 0..n.div_ceil(cols) {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        if ui.is_rect_visible(r) {
            for i in 0..cols.min(n - row * cols) {
                draw(ui, Rect::from_min_size(r.min + vec2(i as f32 * (w + 20.0), 0.0), vec2(w, h)), row * cols + i);
            }
        }
    }
}

fn badge(ui: &Ui, at: egui::Pos2, align: Align2, text: &str, bg: Color32) -> Rect {
    let g = ui.painter().layout_no_wrap(text.to_string(), bold(12.0), Color32::WHITE);
    let r = align.anchor_size(at, g.size() + vec2(12.0, 4.0));
    ui.painter().rect_filled(r, 5.0, bg);
    ui.painter().galley(r.min + vec2(6.0, 2.0), g, Color32::WHITE);
    r
}

/// How far a recording was watched, along its picture's bottom.
fn progress(ui: &Ui, pic: Rect, part: f32, p: Pal) {
    let bar = Rect::from_min_max(pos2(pic.left(), pic.bottom() - 4.0), pic.max);
    let c = CornerRadius { nw: 0, ne: 0, sw: 12, se: 12 };
    ui.painter().rect_filled(bar, c, Color32::from_white_alpha(90));
    ui.painter().rect_filled(Rect::from_min_max(bar.min, pos2(bar.left() + bar.width() * part.clamp(0.0, 1.0), bar.bottom())), CornerRadius { se: 0, ..c }, p.accent);
}

pub fn text_w(ui: &Ui, t: &str, f: egui::FontId) -> f32 {
    ui.painter().layout_no_wrap(t.to_string(), f, Color32::WHITE).size().x
}

/// A text field without its own box.
pub fn bare_field(ui: &mut Ui) {
    let v = &mut ui.style_mut().visuals;
    v.extreme_bg_color = Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.selection.stroke = Stroke::NONE;
}

/// User text over several lines, Hebrew in the right order; it can be selected and copied.
pub fn bidi_label(ui: &mut Ui, text: &str, f: egui::FontId, color: Color32, width: f32, rows: usize) {
    if bidi::has_rtl(text) {
        let all = bidi::Reading { width, full: true, rows, ..bidi::Reading::new(text, egui::TextFormat::simple(f, color)) };
        all.show(ui).0.context_menu(|ui| {
            if ui.button("Copy").clicked() {
                ui.ctx().copy_text(text.to_string());
            }
        });
    } else {
        ui.scope(|ui| {
            ui.set_max_width(width);
            ui.add(egui::Label::new(egui::RichText::new(text).font(f).color(color)).wrap().selectable(true));
        });
    }
}

/// One line of user text (channel names…) at `pos`, left-aligned, in the right order even
/// when it's Hebrew or Arabic. Returns the drawn rect.
pub fn line_at(ui: &Ui, pos: egui::Pos2, text: &str, font: egui::FontId, color: Color32, max_w: f32) -> Rect {
    let g = bidi::galley(ui.painter(), text, font, color, max_w.max(1.0), 1);
    let size = g.size();
    let x = bidi::draw_x(&g, pos.x, pos.x + size.x);
    ui.painter().galley(pos2(x, pos.y), g, color);
    Rect::from_min_size(pos, size)
}

pub fn quality_label(q: u32) -> String {
    match q {
        0 => "Best".into(),
        1 => "Audio only".into(),
        q => format!("{q}p"),
    }
}

/// A setting: what it is on the left, its control on the right.
fn row(ui: &mut Ui, p: Pal, label: &str, about: &str, control: impl FnOnce(&mut Ui)) {
    let w = ui.available_width().min(760.0);
    ui.horizontal(|ui| {
        ui.set_max_width(w);
        ui.vertical(|ui| {
            ui.set_width((w - 240.0).max(200.0));
            ui.label(egui::RichText::new(label).font(bold(15.0)).color(p.text));
            if !about.is_empty() {
                ui.label(egui::RichText::new(about).font(font(13.0)).color(p.dim));
            }
        });
        ui.allocate_ui_with_layout(vec2(230.0, 30.0), egui::Layout::right_to_left(egui::Align::Center), control);
    });
    ui.add_space(12.0);
}

/// A heading between settings.
fn sub(ui: &mut Ui, p: Pal, t: &str) {
    ui.add_space(6.0);
    ui.label(egui::RichText::new(t).font(bold(13.5)).color(p.accent));
    ui.add_space(8.0);
}

/// Catches what's clicked beside a panel that's open: true when something was, to close it.
/// (Below the panels' layer: those cut a hole in the video.)
fn shade(ui: &Ui, id: &str, r: Rect) -> bool {
    let a = egui::Area::new(Id::new(id)).order(egui::Order::Middle).constrain(false).fade_in(false).fixed_pos(r.min).show(ui.ctx(), |ui| ui.allocate_exact_size(r.size(), Sense::click()).1);
    ui.ctx().move_to_top(a.response.layer_id);
    a.inner.clicked() || a.inner.secondary_clicked()
}

fn switch(ui: &mut Ui, p: Pal, on: &mut bool, label: &str, about: &str) {
    row(ui, p, label, about, |ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(44.0, 24.0), Sense::click());
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            *on = !*on;
        }
        let k = ui.ctx().animate_bool_with_time(ui.id().with(label), *on, 0.14);
        ui.painter().rect_filled(r, 12.0, lerp_color(p.line, p.accent, k));
        ui.painter().circle_filled(pos2(egui::lerp(r.left() + 12.0..=r.right() - 12.0, k), r.center().y), 8.5, Color32::WHITE);
    });
}

fn slider(ui: &mut Ui, p: Pal, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>) {
    row(ui, p, label, "", |ui| {
        ui.add(egui::Slider::new(v, range).step_by(0.5));
    });
}

/// A list of words to add to and take from.
fn list_editor(ui: &mut Ui, p: Pal, drafts: &mut std::collections::HashMap<&'static str, String>, key: &'static str, label: &str, about: &str, list: &mut Vec<String>) {
    row(ui, p, label, about, |ui| {
        let draft = drafts.entry(key).or_default();
        let add = ui.button("Add").clicked();
        ui.visuals_mut().extreme_bg_color = p.field;
        ui.visuals_mut().widgets.inactive.bg_stroke = Stroke::new(1.0, p.line);
        let te = bidi::text_edit(ui, draft, font(14.0), false, key, |t| t.desired_width(130.0));
        if add || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
            let w = draft.trim().to_string();
            if !w.is_empty() && !list.contains(&w) {
                list.push(w);
            }
            draft.clear();
        }
    });
    if !list.is_empty() {
        let mut gone = None;
        ui.horizontal_wrapped(|ui| {
            for (i, w) in list.iter().enumerate() {
                if ui.button(bidi::wt(ui, format!("{}  {}", bidi::isolate(w), icon::CLOSE))).on_hover_text("Remove").clicked() {
                    gone = Some(i);
                }
            }
        });
        if let Some(i) = gone {
            list.remove(i);
        }
        ui.add_space(12.0);
    }
}

pub fn centered_note(ui: &mut Ui, p: Pal, ic: &str, title: &str, body: &str) {
    ui.add_space(70.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new(ic).font(icon_font(40.0)).color(p.dim));
        ui.add_space(10.0);
        bidi::label(ui, egui::RichText::new(title).font(bold(20.0)).color(p.text));
        ui.add_space(4.0);
        ui.set_max_width(520.0);
        bidi::label(ui, egui::RichText::new(body).color(p.dim));
    });
}

pub fn icon_button(ui: &mut Ui, r: Rect, ic: &str, size: f32, p: Pal, tip: &str) -> egui::Response {
    let resp = ui.interact(r, Id::new(("ib", ic, r.min.x as i32, r.min.y as i32)), Sense::click());
    let h = hover_fade(ui, resp.id, resp.hovered());
    if h > 0.0 {
        let press = if resp.is_pointer_button_down_on() { 0.9 } else { 1.0 };
        ui.painter().circle_filled(r.center(), r.width().min(r.height()) / 2.0 * press, p.hover.gamma_multiply(h));
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, ic, icon_font(size), p.text);
    if tip.is_empty() { resp } else { resp.tip(tip) }
}

pub fn pill(ui: &mut Ui, r: Rect, label: &str, strong: bool, p: Pal) -> egui::Response {
    let resp = ui.interact(r, Id::new(("pill", label, r.min.x as i32, r.min.y as i32)), Sense::click());
    let (bg, fg) = if strong { (p.chip_on, p.chip_on_text) } else { (p.surface, p.text) };
    let h = hover_fade(ui, resp.id, resp.hovered());
    ui.painter().rect_filled(r, r.height() / 2.0, bg.gamma_multiply(1.0 - 0.15 * h));
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, bold(14.0), fg);
    resp
}

pub fn chip(ui: &mut Ui, label: &str, on: bool, p: Pal) -> egui::Response {
    let g = ui.painter().layout_no_wrap(label.to_string(), bold(14.0), p.text);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 24.0, 32.0), Sense::click());
    let h = hover_fade(ui, resp.id, resp.hovered());
    let sel = ui.ctx().animate_bool_with_time_and_easing(resp.id.with("on"), on, 0.16, egui::emath::easing::cubic_out);
    let bg = lerp_color(lerp_color(p.surface, p.line, h), p.chip_on, sel);
    let fg = lerp_color(p.text, p.chip_on_text, sel);
    ui.painter().rect_filled(r, 8.0, bg);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, bold(14.0), fg);
    resp
}

/// 0..1, easing from 0 to 1 over `secs` from when `id` started being drawn: call it each
/// frame something is shown; if it wasn't shown the frame before, it fades in again.
pub fn appear(ui: &Ui, id: Id, secs: f32) -> f32 {
    let now = ui.input(|i| i.time);
    let pass = ui.ctx().cumulative_pass_nr();
    let key = id.with("appear");
    let since = ui.data_mut(|d| {
        let e = d.get_temp_mut_or_insert_with(key, || (now, pass));
        if e.1 + 1 < pass {
            e.0 = now;
        }
        e.1 = pass;
        e.0
    });
    let t = ((now - since) as f32 / secs).clamp(0.0, 1.0);
    if t < 1.0 {
        ui.ctx().request_repaint();
    }
    1.0 - (1.0 - t).powi(3)
}

/// 0..1, easing toward 1 while `hovered` (hover highlights fade instead of blinking).
pub fn hover_fade(ui: &Ui, id: Id, hovered: bool) -> f32 {
    ui.ctx().animate_bool_with_time_and_easing(id.with("hover-fade"), hovered, 0.12, egui::emath::easing::cubic_out)
}

pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// The color of a placeholder whose content is on its way: a slow, soft pulse.
pub fn skeleton(ui: &Ui, p: Pal) -> Color32 {
    let t = ui.input(|i| i.time) as f32;
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
    lerp_color(p.surface, p.line, 0.5 + 0.5 * (t * 2.6).sin())
}

/// A placeholder card.
fn skeleton_card(ui: &Ui, r: Rect, c: Color32) {
    let th = Rect::from_min_size(r.min, vec2(r.width(), r.width() * 9.0 / 16.0));
    ui.painter().rect_filled(th, 12.0, c);
    ui.painter().circle_filled(pos2(r.left() + 19.0, th.bottom() + 30.0), 19.0, c);
    ui.painter().rect_filled(Rect::from_min_size(pos2(r.left() + 48.0, th.bottom() + 14.0), vec2((r.width() - 60.0) * 0.9, 15.0)), 6.0, c);
    ui.painter().rect_filled(Rect::from_min_size(pos2(r.left() + 48.0, th.bottom() + 40.0), vec2((r.width() - 60.0) * 0.55, 12.0)), 6.0, c);
}

pub fn spinner(ui: &Ui, c: egui::Pos2, p: Pal) {
    let t = ui.input(|i| i.time) as f32;
    let n = 8;
    for i in 0..n {
        let a = t * 6.0 + i as f32 * std::f32::consts::TAU / n as f32;
        let alpha = ((i as f32 + 1.0) / n as f32 * 255.0) as u8;
        ui.painter().circle_filled(c + vec2(a.cos(), a.sin()) * 9.0, 2.2, Color32::from_rgba_unmultiplied(p.dim.r(), p.dim.g(), p.dim.b(), alpha));
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_text() {
        assert_eq!(plain_markdown("**Hi** [my site](https://a.b) and [x"), "Hi my site (https://a.b) and [x");
        assert_eq!(plain_markdown("[a.b](https://a.b)"), "https://a.b");
    }
}
