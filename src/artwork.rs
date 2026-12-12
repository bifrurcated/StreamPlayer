pub(crate) mod emote_cache;
pub(crate) mod emote_transport;

use crate::services::Services;
use anyhow::{ensure, Context, Result};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions, Vec2};
use image::{AnimationDecoder, ImageFormat, RgbaImage};
use std::{
    collections::HashMap,
    io::Cursor,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

struct Picture {
    frames: Vec<(Arc<ColorImage>, u64)>,
    period: u64,
    cache_bytes: usize,
}
struct Entry {
    image: Option<Picture>,
    texture: Option<TextureHandle>,
    cache_bytes: usize,
    frame: usize,
    touched: Instant,
    failed: bool,
}
pub struct Artwork {
    queue: mpsc::SyncSender<String>,
    done: mpsc::Receiver<(String, Option<Picture>)>,
    entries: HashMap<String, Entry>,
    started: Instant,
}

fn scaled(img: RgbaImage, limit: u32) -> ColorImage {
    let img = if img.width().max(img.height()) > limit {
        image::DynamicImage::ImageRgba8(img)
            .thumbnail(limit, limit)
            .into_rgba8()
    } else {
        img
    };
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], &img)
}

fn decode(data: &[u8]) -> Result<Picture> {
    let fmt = image::guess_format(data)?;
    let (w, h) = image::ImageReader::with_format(Cursor::new(data), fmt).into_dimensions()?;
    ensure!(
        w > 0 && h > 0 && u64::from(w) * u64::from(h) <= 8_000_000,
        "{}",
        crate::i18n::text("Размер изображения")
    );
    let mut frames = Vec::new();
    let mut period = 0;
    let mut bytes = 0;
    let iter = match fmt {
        ImageFormat::Gif => {
            Some(image::codecs::gif::GifDecoder::new(Cursor::new(data))?.into_frames())
        }
        ImageFormat::WebP => {
            let d = image::codecs::webp::WebPDecoder::new(Cursor::new(data))?;
            d.has_animation().then(|| d.into_frames())
        }
        ImageFormat::Png => {
            let d = image::codecs::png::PngDecoder::new(Cursor::new(data))?;
            if d.is_apng()? {
                Some(d.apng()?.into_frames())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(iter) = iter {
        for frame in iter.take(160) {
            let frame = frame?;
            let (num, den) = frame.delay().numer_denom_ms();
            let ms = (num / den.max(1)).clamp(16, 60_000);
            let img = scaled(frame.into_buffer(), 384);
            bytes += img.pixels.len() * 4;
            period += u64::from(ms);
            frames.push((Arc::new(img), period));
            if bytes >= 8 * 1024 * 1024 {
                break;
            }
        }
    } else {
        let img = scaled(
            image::load_from_memory_with_format(data, fmt)?.into_rgba8(),
            960,
        );
        bytes = img.pixels.len() * 4;
        frames.push((Arc::new(img), 0));
    }
    let (first, _) = frames
        .first()
        .context(crate::i18n::text("Пустое изображение"))?;
    // A still transfers its pixels to the renderer. Animation frames stay in
    // RAM and the current frame also occupies a texture.
    let cache_bytes = if frames.len() == 1 {
        bytes
    } else {
        bytes + first.pixels.len() * 4
    };
    Ok(Picture {
        frames,
        period,
        cache_bytes,
    })
}

impl Artwork {
    pub fn new(services: Services, ctx: egui::Context) -> Self {
        let (queue, jobs) = mpsc::sync_channel::<String>(64);
        let jobs = Arc::new(Mutex::new(jobs));
        // Do not accumulate a full download queue of decoded animation frames
        // if egui stops painting, for example while the window is minimized.
        let (out, done) = mpsc::sync_channel(3);
        let cache = emote_cache::EmoteCache::for_user();
        let emotes = emote_transport::Transport::shared();
        for _ in 0..3 {
            let (jobs, out, services, ctx) =
                (jobs.clone(), out.clone(), services.clone(), ctx.clone());
            let cache = cache.clone();
            let emotes = emotes.clone();
            std::thread::spawn(move || loop {
                let job = jobs.lock().unwrap().recv();
                let Ok(url) = job else { break };
                let img = cache
                    .load(&url, || {
                        if url.starts_with(emote_transport::BTTV_IMAGE_PREFIX) {
                            emotes.fetch_with_limit(&url, 8 * 1024 * 1024)
                        } else {
                            services.asset(&url)
                        }
                    })
                    .ok();
                if out.send((url, img)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
        Self {
            queue,
            done,
            entries: HashMap::new(),
            started: Instant::now(),
        }
    }

    pub fn poll(&mut self) {
        while let Ok((url, img)) = self.done.try_recv() {
            if let Some(entry) = self.entries.get_mut(&url) {
                entry.failed = img.is_none();
                entry.cache_bytes = img.as_ref().map_or(0, |picture| picture.cache_bytes);
                entry.image = img;
            }
        }
        let mut bytes = 0;
        self.entries.retain(|_, entry| {
            let keep = entry.touched.elapsed() < Duration::from_secs(60);
            if keep {
                bytes += entry.cache_bytes;
            }
            keep
        });
        if bytes > 64 * 1024 * 1024 || self.entries.len() > 400 {
            let mut order: Vec<_> = self
                .entries
                .iter()
                .map(|(k, e)| (e.touched, k.clone()))
                .collect();
            order.sort_unstable();
            for (_, key) in order {
                if bytes <= 48 * 1024 * 1024 && self.entries.len() <= 300 {
                    break;
                }
                if let Some(entry) = self.entries.remove(&key) {
                    bytes -= entry.cache_bytes;
                }
            }
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn failed(&self, url: &str) -> bool {
        self.entries.get(url).is_some_and(|entry| entry.failed)
    }

    fn texture(&mut self, ctx: &egui::Context, url: &str) -> Option<(egui::TextureId, egui::Vec2)> {
        if url.is_empty() {
            return None;
        }
        let now = Instant::now();
        if self
            .entries
            .get(url)
            .is_some_and(|e| e.failed && e.touched.elapsed() > Duration::from_secs(60))
        {
            self.entries.remove(url);
        }
        if !self.entries.contains_key(url) {
            self.queue.try_send(url.to_owned()).ok()?;
            self.entries.insert(
                url.into(),
                Entry {
                    image: None,
                    texture: None,
                    cache_bytes: 0,
                    frame: usize::MAX,
                    touched: now,
                    failed: false,
                },
            );
        }
        let entry = self.entries.get_mut(url)?;
        if !entry.failed {
            entry.touched = now;
        }
        if let Some(picture) = &entry.image {
            let still = picture.frames.len() == 1;
            let frame = if still {
                0
            } else {
                let elapsed = self.started.elapsed().as_millis() as u64 % picture.period;
                let i = picture
                    .frames
                    .partition_point(|(_, until)| *until <= elapsed);
                ctx.request_repaint_after(Duration::from_millis(picture.frames[i].1 - elapsed));
                i
            };
            if entry.frame != frame {
                let img = Arc::clone(&picture.frames[frame].0);
                match &mut entry.texture {
                    Some(tex) => tex.set(img, TextureOptions::LINEAR),
                    None => {
                        entry.texture = Some(ctx.load_texture(url, img, TextureOptions::LINEAR))
                    }
                }
                entry.frame = frame;
            }
            if still {
                entry.image = None;
            }
        }
        let texture = entry.texture.as_ref()?;
        Some((texture.id(), texture.size_vec2()))
    }

    pub fn image(&mut self, ui: &mut egui::Ui, url: &str, height: f32) -> Option<egui::Response> {
        let top = ui.next_widget_position().y;
        let near_viewport =
            top + 2. * height >= ui.clip_rect().top() && top <= ui.clip_rect().bottom() + height;
        let texture = if near_viewport {
            Some(self.texture(ui.ctx(), url)?.0)
        } else {
            None
        };

        // Rows outside the viewport still contribute to the scroll offset.
        // Measure loaded images there without scheduling downloads or animation.
        let entry = self.entries.get(url)?;
        let size = if let Some(picture) = &entry.image {
            let [width, height] = picture.frames.first()?.0.size;
            egui::vec2(width as f32, height as f32)
        } else {
            entry.texture.as_ref()?.size_vec2()
        };
        let scale = (height / size.y).min(ui.available_width().max(height) / size.x);
        let size = size * scale;
        Some(match texture {
            Some(id) => ui.image((id, size)),
            None => ui.allocate_exact_size(size, egui::Sense::hover()).1,
        })
    }

    pub fn size_within_width(&self, url: &str, max_width: f32) -> Option<Vec2> {
        let size = self.entries.get(url)?.texture.as_ref()?.size_vec2();
        Some(size * (max_width / size.x).min(1.))
    }

    pub fn paint_in(&mut self, ui: &egui::Ui, url: &str, rect: egui::Rect) -> bool {
        if let Some((id, size)) = self.texture(ui.ctx(), url) {
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            let target = egui::Rect::from_center_size(rect.center(), size * scale);
            ui.painter().image(
                id,
                target,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                egui::Color32::WHITE,
            );
            true
        } else {
            false
        }
    }

    pub(crate) fn paint_region(
        &mut self,
        painter: &egui::Painter,
        url: &str,
        rect: egui::Rect,
        uv: egui::Rect,
    ) {
        if let Some((texture, _)) = self.texture(painter.ctx(), url) {
            painter.image(texture, rect, uv, egui::Color32::WHITE);
        }
    }

    pub fn cover(&mut self, ui: &egui::Ui, url: &str, rect: egui::Rect) -> bool {
        self.cover_rounded(ui, url, rect, 0)
    }

    pub fn cover_rounded(
        &mut self,
        ui: &egui::Ui,
        url: &str,
        rect: egui::Rect,
        radius: u8,
    ) -> bool {
        if !ui.is_rect_visible(rect) || !rect.is_positive() {
            return false;
        }
        let Some((id, size)) = self.texture(ui.ctx(), url) else {
            return false;
        };
        let factor = (rect.width() / size.x).max(rect.height() / size.y);
        let uv = egui::Rect::from_center_size(
            egui::pos2(0.5, 0.5),
            egui::vec2(
                rect.width() / (factor * size.x),
                rect.height() / (factor * size.y),
            ),
        );
        egui::Image::new((id, rect.size()))
            .uv(uv)
            .corner_radius(radius)
            .paint_at(ui, rect);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_image_keeps_its_size_across_the_scroll_clip_without_queuing_hidden_images() {
        let url = "badge";
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(40, 20)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let (queue, jobs) = mpsc::sync_channel(1);
        let (worker, done) = mpsc::sync_channel(1);
        let mut art = Artwork {
            queue,
            done,
            entries: HashMap::new(),
            started: Instant::now(),
        };
        let ctx = egui::Context::default();
        assert!(art.texture(&ctx, url).is_none());
        worker
            .send((
                jobs.recv().unwrap(),
                Some(decode(&png.into_inner()).unwrap()),
            ))
            .unwrap();
        art.poll();
        // The image goes out of view before its first texture upload and again after upload.
        for hidden in [true, false, true, false] {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if hidden {
                        ui.set_clip_rect(ui.clip_rect().translate(egui::vec2(0., 250.)));
                        assert!(art.image(ui, "never-loaded", 18.).is_none());
                    }
                    assert_eq!(
                        art.image(ui, url, 18.).unwrap().rect.size(),
                        egui::vec2(36., 18.)
                    );
                });
            });
            assert!(matches!(jobs.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }
    }

    #[test]
    fn static_preview_releases_pixels_after_upload_and_keeps_texture_in_budget() {
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(960, 540)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let picture = decode(&png.into_inner()).unwrap();
        let pixels = Arc::downgrade(&picture.frames[0].0);
        let (queue, jobs) = mpsc::sync_channel(1);
        let (worker, done) = mpsc::sync_channel(1);
        let mut art = Artwork {
            queue,
            done,
            entries: HashMap::new(),
            started: Instant::now(),
        };
        let ctx = egui::Context::default();
        let url = "preview";
        assert!(art.texture(&ctx, url).is_none());
        worker.send((jobs.recv().unwrap(), Some(picture))).unwrap();
        art.poll();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            assert!(art.texture(ctx, url).is_some());
        });
        drop(output);
        assert!(pixels.upgrade().is_none());
        assert_eq!(art.entries[url].cache_bytes, 960 * 540 * 4);
        let id = art.entries[url].texture.as_ref().unwrap().id();
        assert_eq!(art.texture(&ctx, url).unwrap().0, id);
        art.entries.get_mut(url).unwrap().touched -= Duration::from_secs(61);
        art.poll();
        assert!(!art.entries.contains_key(url));
        assert!(art.texture(&ctx, url).is_none());
        assert_eq!(jobs.recv().unwrap(), url);
    }

    #[test]
    #[ignore = "loads public Twitch and 7TV CDN images and paints both through egui"]
    fn live_picker_paints_both_providers() {
        let ctx = egui::Context::default();
        let mut art = Artwork::new(Services::new().unwrap(), ctx.clone());
        let urls = [
            "https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/2.0",
            "https://cdn.7tv.app/emote/01FNEXWQJG000FZADBM40VPG4E/1x.webp",
        ];
        let deadline = Instant::now() + Duration::from_secs(45);
        loop {
            art.poll();
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    for url in urls {
                        let (rect, _) =
                            ui.allocate_exact_size(egui::vec2(50., 50.), egui::Sense::hover());
                        art.paint_in(ui, url, rect);
                    }
                });
            });
            let meshes = ctx.tessellate(frame.shapes, frame.pixels_per_point);
            let both = urls.iter().all(|url| {
                art.entries.get(*url).and_then(|e| e.texture.as_ref()).is_some_and(|texture| {
                    meshes.iter().any(|shape| matches!(&shape.primitive,
                        egui::epaint::Primitive::Mesh(mesh) if mesh.texture_id == texture.id() && !mesh.indices.is_empty()))
                })
            });
            if both {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "emote textures did not reach painted meshes"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(art.entries[urls[1]].image.as_ref().unwrap().frames.len() > 1);
    }
}
