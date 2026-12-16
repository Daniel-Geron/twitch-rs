//! Emotes and badges, moving or not: decoded off the UI thread, shrunk to the exact size
//! they're drawn at, and all frames of one put side by side in one texture, so moving it only
//! means drawing another part of it. The ones not on screen for a while are let go.

use crate::images::{Pool, bytes};
use egui::{Color32, ColorImage, Rect, TextureHandle, TextureOptions, Vec2, pos2, vec2};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};

/// A change to the picture's colors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Filter {
    #[default]
    None,
    /// BetterTTV's / FrankerFaceZ's "cursed"
    Cursed,
    Red,
}

struct Frames {
    img: ColorImage,
    /// one frame's size, and how many are in a row
    w: usize,
    h: usize,
    cols: usize,
    /// when each frame ends (ms from the start)
    ends: Vec<u32>,
}

struct Sprite {
    tex: TextureHandle,
    /// one frame's share of the texture, and how many are in a row
    cell: Vec2,
    cols: usize,
    ends: Vec<u32>,
    size: Vec2,
}

enum Entry {
    Loading,
    Ready(Sprite, f64),
    Failed,
}

type Key = (String, u32, Filter);

/// What to draw.
pub struct Picture {
    pub tex: egui::TextureId,
    pub uv: Rect,
    /// in pixels
    pub size: Vec2,
}

pub struct Sprites {
    ctx: egui::Context,
    pool: Pool,
    map: HashMap<Key, Entry>,
    /// sizes by (URL, height), kept when the picture is let go, so text doesn't move
    sizes: HashMap<(String, u32), Vec2>,
    tx: Sender<(Key, Option<Frames>)>,
    rx: Receiver<(Key, Option<Frames>)>,
    /// counts up when a new size is known (lines were laid out with a guess)
    pub sized: u64,
}

const MAX_FRAMES: usize = 90;

fn shrink(rgba: image::RgbaImage, h: u32) -> image::RgbaImage {
    let (w0, h0) = (rgba.width().max(1), rgba.height().max(1));
    let w = ((w0 as f32 * h as f32 / h0 as f32).round() as u32).clamp(1, h * 8);
    if (w, h) == (w0, h0) {
        return rgba;
    }
    // (with see-through pixels' colors left out, or edges get a dark rim)
    let mut p = rgba;
    for px in p.pixels_mut() {
        let a = px[3] as u32;
        for c in 0..3 {
            px[c] = ((px[c] as u32 * a + 127) / 255) as u8;
        }
    }
    let mut out = image::imageops::resize(&p, w, h, image::imageops::FilterType::Triangle);
    for px in out.pixels_mut() {
        let a = px[3] as u32;
        if a > 0 {
            for c in 0..3 {
                px[c] = ((px[c] as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
    out
}

fn filtered(img: &mut image::RgbaImage, f: Filter) {
    if f == Filter::None {
        return;
    }
    for p in img.pixels_mut() {
        let g = 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32;
        let c = match f {
            // grey, darker, with more contrast
            Filter::Cursed => [((g * 0.7 - 128.0) * 2.0 + 128.0).clamp(0.0, 255.0); 3],
            _ => [(g * 0.6 + 110.0).min(255.0), g * 0.35, g * 0.3],
        };
        for i in 0..3 {
            p[i] = c[i] as u8;
        }
    }
}

fn decode(data: &[u8], h: u32, filter: Filter) -> Option<Frames> {
    use image::AnimationDecoder;
    use std::io::Cursor;
    let mut frames: Vec<(image::RgbaImage, u32)> = vec![];
    let mut add = |f: image::Frame| {
        let (a, b) = f.delay().numer_denom_ms();
        let ms = a / b.max(1);
        // (browsers show frames that ask for 10 ms or less for 100 ms)
        frames.push((shrink(f.into_buffer(), h), if ms <= 10 { 100 } else { ms }));
    };
    match image::guess_format(data).ok()? {
        image::ImageFormat::Gif => image::codecs::gif::GifDecoder::new(Cursor::new(data)).ok()?.into_frames().map_while(Result::ok).take(600).for_each(&mut add),
        image::ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(data)).ok()?;
            if d.has_animation() {
                d.into_frames().map_while(Result::ok).take(600).for_each(&mut add);
            }
        }
        _ => {}
    }
    if frames.is_empty() {
        frames.push((shrink(image::load_from_memory(data).ok()?.to_rgba8(), h), 0));
    }
    // long ones keep every other frame (or fewer), at the same speed
    while frames.len() > MAX_FRAMES {
        let mut out: Vec<(image::RgbaImage, u32)> = vec![];
        for (i, f) in frames.into_iter().enumerate() {
            match out.last_mut() {
                Some(l) if i % 2 == 1 => l.1 += f.1,
                _ => out.push(f),
            }
        }
        frames = out;
    }
    let (w, h) = (frames[0].0.width() as usize, frames[0].0.height() as usize);
    let cols = (2048 / w).clamp(1, frames.len());
    let rows = frames.len().div_ceil(cols);
    let mut img = ColorImage::filled([w * cols, h * rows], Color32::TRANSPARENT);
    let px = img.pixels_mut();
    let mut ends = vec![];
    let mut t = 0;
    for (i, (mut f, ms)) in frames.into_iter().enumerate() {
        filtered(&mut f, filter);
        let (x0, y0) = ((i % cols) * w, (i / cols) * h);
        for (y, row) in f.as_raw().chunks_exact(f.width() as usize * 4).enumerate().take(h) {
            for (x, p) in row.chunks_exact(4).enumerate().take(w) {
                px[(y0 + y) * w * cols + x0 + x] = Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]);
            }
        }
        t += ms;
        ends.push(t);
    }
    Some(Frames { img, w, h, cols, ends })
}

impl Sprites {
    pub fn new(ctx: &egui::Context, pool: Pool) -> Sprites {
        let (tx, rx) = channel();
        Sprites { ctx: ctx.clone(), pool, map: HashMap::new(), sizes: HashMap::new(), tx, rx, sized: 0 }
    }

    /// The size (pixels) of the picture drawn `h` pixels tall, once it's known.
    pub fn size(&self, url: &str, h: u32) -> Option<Vec2> {
        self.sizes.get(&(url.to_string(), h)).copied()
    }

    /// The picture as it looks now (asks for the next frame in time), or None while it loads
    /// (it's requested on the first call). `moving`: false shows the first frame.
    pub fn get(&mut self, url: &str, h: u32, filter: Filter, moving: bool) -> Option<Picture> {
        if url.is_empty() || h == 0 {
            return None;
        }
        let now = self.ctx.input(|i| i.time);
        let key = (url.to_string(), h, filter);
        match self.map.get_mut(&key) {
            Some(Entry::Ready(s, used)) => {
                *used = now;
                let total = s.ends.last().copied().unwrap_or(0);
                let i = if moving && s.ends.len() > 1 && total > 0 {
                    // (the same emote moves in step everywhere)
                    let t = ((now * 1000.0) as u64 % total as u64) as u32;
                    let i = s.ends.partition_point(|e| *e <= t);
                    let left = (s.ends[i] - t).max(33);
                    self.ctx.request_repaint_after(std::time::Duration::from_millis(left as u64));
                    i
                } else {
                    0
                };
                let at = vec2((i % s.cols) as f32 * s.cell.x, (i / s.cols) as f32 * s.cell.y);
                return Some(Picture { tex: s.tex.id(), uv: Rect::from_min_size(pos2(at.x, at.y), s.cell), size: s.size });
            }
            Some(_) => return None,
            None => {}
        }
        self.map.insert(key.clone(), Entry::Loading);
        let (tx, ctx) = (self.tx.clone(), self.ctx.clone());
        self.pool.push(move || {
            let f = bytes(&key.0).and_then(|b| decode(&b, key.1, key.2));
            let _ = tx.send((key, f));
            ctx.request_repaint();
        });
        None
    }

    /// Once per frame: takes in what arrived, lets go of what wasn't drawn for a while.
    pub fn poll(&mut self) {
        let now = self.ctx.input(|i| i.time);
        while let Ok((key, f)) = self.rx.try_recv() {
            let e = match f {
                Some(f) => {
                    let size = vec2(f.w as f32, f.h as f32);
                    if self.sizes.insert((key.0.clone(), key.1), size).is_none() {
                        self.sized += 1;
                    }
                    let sheet = vec2(f.img.size()[0] as f32, f.img.size()[1] as f32);
                    let tex = self.ctx.load_texture("emote", f.img, TextureOptions::LINEAR);
                    Entry::Ready(Sprite { tex, cell: size / sheet, cols: f.cols, ends: f.ends, size }, now)
                }
                None => Entry::Failed,
            };
            self.map.insert(key, e);
        }
        if self.map.len() > 80 {
            self.map.retain(|_, e| !matches!(e, Entry::Ready(_, used) if now - *used > 20.0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_side_by_side() {
        let mut gif = vec![];
        {
            let mut e = image::codecs::gif::GifEncoder::new(&mut gif);
            for c in [[255, 0, 0, 255], [0, 0, 255, 255]] {
                let f = image::RgbaImage::from_pixel(8, 4, image::Rgba(c));
                e.encode_frame(image::Frame::from_parts(f, 0, 0, image::Delay::from_numer_denom_ms(50, 1))).unwrap();
            }
        }
        let f = decode(&gif, 8, Filter::None).unwrap();
        assert_eq!((f.w, f.h, f.cols, f.ends.as_slice()), (16, 8, 2, &[50, 100][..]));
        assert!(f.img.pixels()[0].r() > 200 && f.img.pixels()[16].b() > 200);
        let f = decode(&gif, 8, Filter::Cursed).unwrap();
        assert_eq!(f.img.pixels()[0].r(), f.img.pixels()[0].b());
    }
}
