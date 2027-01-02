//! Cover art: fetched in the background, cut to squares, cached on disk and
//! kept on the GPU only while it is on screen.
//!
//! Large covers also yield the "ambience" of the playing record: a blurred
//! backdrop and an accent colour the whole window takes on.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

use egui::{Color32, ColorImage, TextureHandle, TextureId, TextureOptions};
use image::imageops::FilterType;
use image::{DynamicImage, RgbImage};

use crate::config::{self, fnv};
use crate::source::{Backend, Registry};

pub const THUMB: u32 = 256;
pub const LARGE: u32 = 720;
/// Average brightness a backdrop may have, of 255.
const ROOM_LIGHT: f32 = 110.0;
/// How much of its colour the cover gives to the backdrop.
const ROOM_COLOR: f32 = 0.7;
/// Versions kept of each cover, every one half the size of the one before.
const LEVELS: usize = 3;
const WORKERS: usize = 4;
/// Requests beyond this are dropped (oldest first) during fast scrolling.
const MAX_QUEUE: usize = 160;
/// Thumbnail textures kept on the GPU.
const MAX_TEXTURES: usize = 360;

#[derive(Clone, Hash, PartialEq, Eq, Debug)]
pub struct CoverKey {
    pub source: String,
    pub cover: String,
    pub large: bool,
}

struct Job {
    key: CoverKey,
    backend: Arc<dyn Backend>,
}

struct Decoded {
    key: CoverKey,
    /// The cover and its smaller versions, largest first.
    image: Option<Vec<ColorImage>>,
    ambience: Option<(ColorImage, Option<Color32>)>,
}

pub struct Ambience {
    pub backdrop: TextureHandle,
    pub accent: Option<Color32>,
}

enum Slot {
    Pending,
    Missing,
    Ready {
        textures: Vec<TextureHandle>,
        used: u64,
    },
}

/// A cover on the GPU, in falling sizes. Drawn from one that is much larger
/// than its place on screen, it would flicker and look jagged.
#[derive(Clone, Copy)]
pub struct Art {
    sizes: [(u32, TextureId); LEVELS],
}

impl Art {
    fn new(textures: &[TextureHandle]) -> Option<Self> {
        let of = |t: &TextureHandle| (t.size()[0] as u32, t.id());
        let mut sizes = [of(textures.last()?); LEVELS];
        for (slot, texture) in sizes.iter_mut().zip(textures) {
            *slot = of(texture);
        }
        Some(Self { sizes })
    }

    /// The smallest version that still has `pixels` across.
    pub fn at(&self, pixels: f32) -> TextureId {
        self.sizes
            .iter()
            .rev()
            .find(|(size, _)| *size as f32 >= pixels)
            .unwrap_or(&self.sizes[0])
            .1
    }
}

type Queue = Arc<(Mutex<VecDeque<Job>>, Condvar)>;

pub struct Covers {
    queue: Queue,
    rx: Receiver<Decoded>,
    slots: HashMap<CoverKey, Slot>,
    ambience: HashMap<CoverKey, Ambience>,
    registry: Registry,
    frame: u64,
}

impl Covers {
    pub fn new(registry: Registry, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let queue: Queue = Arc::default();
        let (tx, rx) = mpsc::channel();
        let wake = Arc::new(wake);
        for n in 0..WORKERS {
            let queue = queue.clone();
            let tx: Sender<Decoded> = tx.clone();
            let wake = wake.clone();
            let _ = std::thread::Builder::new()
                .name(format!("canora-cover-{n}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let (lock, cond) = &*queue;
                            let Ok(mut q) = lock.lock() else { return };
                            loop {
                                if let Some(job) = q.pop_front() {
                                    break job;
                                }
                                q = match cond.wait(q) {
                                    Ok(q) => q,
                                    Err(_) => return,
                                };
                            }
                        };
                        // A picture that breaks its decoder is a missing one.
                        let key = job.key.clone();
                        let decoded = crate::decode::guarded(|| Ok(work(job))).unwrap_or(Decoded {
                            key,
                            image: None,
                            ambience: None,
                        });
                        if tx.send(decoded).is_err() {
                            return;
                        }
                        wake();
                    }
                });
        }
        Self {
            queue,
            rx,
            slots: HashMap::new(),
            ambience: HashMap::new(),
            registry,
            frame: 0,
        }
    }

    /// The texture for a cover, requesting it if needed.
    pub fn get(&mut self, source: &str, cover: Option<&str>, large: bool) -> Option<Art> {
        let cover = cover?;
        let key = CoverKey {
            source: source.to_string(),
            cover: cover.to_string(),
            large,
        };
        match self.slots.get_mut(&key) {
            Some(Slot::Ready { textures, used }) => {
                *used = self.frame;
                return Art::new(textures);
            }
            Some(_) => return None,
            None => {}
        }
        let backend = self.registry.get(source)?;
        self.slots.insert(key.clone(), Slot::Pending);
        let (lock, cond) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            // Newest first: what is on screen now matters more than what
            // scrolled past.
            q.push_front(Job { key, backend });
            while q.len() > MAX_QUEUE {
                if let Some(old) = q.pop_back() {
                    self.slots.remove(&old.key);
                }
            }
        }
        cond.notify_one();
        None
    }

    pub fn ambience(&mut self, source: &str, cover: Option<&str>) -> Option<&Ambience> {
        let cover = cover?;
        // Requesting the large cover also produces its ambience.
        let _ = self.get(source, Some(cover), true);
        self.ambience.get(&CoverKey {
            source: source.to_string(),
            cover: cover.to_string(),
            large: true,
        })
    }

    /// Whether the large picture of this cover is still on its way.
    pub fn pending(&self, source: &str, cover: &str) -> bool {
        matches!(
            self.slots.get(&CoverKey {
                source: source.to_string(),
                cover: cover.to_string(),
                large: true,
            }),
            Some(Slot::Pending)
        )
    }

    /// Upload finished covers. Call once per frame before drawing.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok(done) = self.rx.try_recv() {
            if !self.slots.contains_key(&done.key) {
                continue;
            }
            let name = format!("cover:{}:{}", done.key.source, done.key.cover);
            let slot = match done.image {
                Some(levels) => Slot::Ready {
                    textures: levels
                        .into_iter()
                        .map(|image| ctx.load_texture(&name, image, TextureOptions::LINEAR))
                        .collect(),
                    used: self.frame,
                },
                None => Slot::Missing,
            };
            if let Some((backdrop, accent)) = done.ambience {
                if self.ambience.len() >= 6 {
                    self.ambience.clear();
                }
                self.ambience.insert(
                    done.key.clone(),
                    Ambience {
                        backdrop: ctx.load_texture(
                            format!("{name}:ambience"),
                            backdrop,
                            TextureOptions::LINEAR,
                        ),
                        accent,
                    },
                );
            }
            self.slots.insert(done.key, slot);
        }
        self.evict();
    }

    fn evict(&mut self) {
        let ready = self
            .slots
            .values()
            .filter(|s| matches!(s, Slot::Ready { .. }))
            .count();
        if ready <= MAX_TEXTURES {
            return;
        }
        let mut by_age: Vec<(u64, CoverKey)> = self
            .slots
            .iter()
            .filter_map(|(k, s)| match s {
                Slot::Ready { used, .. } if *used + 2 < self.frame => Some((*used, k.clone())),
                _ => None,
            })
            .collect();
        by_age.sort_by_key(|(used, _)| *used);
        for (_, key) in by_age.into_iter().take(ready - MAX_TEXTURES * 3 / 4) {
            // Dropping the handle frees the texture.
            self.slots.remove(&key);
        }
    }

    /// Forget everything from `source`, e.g. after a rescan or removal.
    pub fn forget_source(&mut self, source: &str) {
        self.slots.retain(|k, _| k.source != source);
        self.ambience.retain(|k, _| k.source != source);
    }

    /// Forget covers that were not found, so they are tried again.
    pub fn retry_missing(&mut self) {
        self.slots.retain(|_, s| !matches!(s, Slot::Missing));
    }
}

fn work(job: Job) -> Decoded {
    let size = if job.key.large { LARGE } else { THUMB };
    let image = square(&job.backend, &job.key.source, &job.key.cover, size);
    let ambience = match (&image, job.key.large) {
        (Some(rgb), true) => Some((backdrop(rgb), accent(rgb))),
        _ => None,
    };
    Decoded {
        image: image.map(levels),
        ambience,
        key: job.key,
    }
}

/// The picture and its smaller versions.
fn levels(mut rgb: RgbImage) -> Vec<ColorImage> {
    let mut all = vec![to_color_image(&rgb)];
    while all.len() < LEVELS {
        let half = (rgb.width() / 2).max(1);
        rgb = image::imageops::resize(&rgb, half, half, FilterType::CatmullRom);
        all.push(to_color_image(&rgb));
    }
    all
}

fn disk_path(source: &str, cover: &str, size: u32) -> PathBuf {
    let hash = fnv(format!("{source}\u{0}{cover}").as_bytes());
    config::cache_dir()
        .join("covers")
        .join(format!("{hash:016x}-{size}.jpg"))
}

fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // Guards against images crafted to exhaust memory.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

/// The cover as a `size`×`size` square, from the disk cache or the source.
fn square(backend: &Arc<dyn Backend>, source: &str, cover: &str, size: u32) -> Option<RgbImage> {
    let path = disk_path(source, cover, size);
    if let Ok(bytes) = std::fs::read(&path)
        && let Some(img) = decode(&bytes)
        && img.width() == size
    {
        return Some(img.to_rgb8());
    }
    let bytes = backend.cover(cover, size).ok()?;
    let img = decode(&bytes)?;
    let square = img
        .resize_to_fill(size, size, FilterType::CatmullRom)
        .to_rgb8();
    let mut encoded = Vec::new();
    if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut encoded, 88)
        .encode_image(&square)
        .is_ok()
    {
        let _ = config::write_private(&path, &encoded);
    }
    Some(square)
}

/// Path of the large cover on disk, fetching it first if needed. Used for
/// the media controls, which want a file URL.
pub fn file_for(backend: &Arc<dyn Backend>, source: &str, cover: &str) -> Option<PathBuf> {
    square(backend, source, cover, LARGE)?;
    let path = disk_path(source, cover, LARGE);
    path.exists().then_some(path)
}

fn to_color_image(rgb: &RgbImage) -> ColorImage {
    ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], rgb.as_raw())
}

fn backdrop(rgb: &RgbImage) -> ColorImage {
    let small = image::imageops::resize(rgb, 40, 40, FilterType::Triangle);
    let mut blurred = image::imageops::fast_blur(&small, 5.0);
    // Text sits on it: a white cover must not make a white room.
    let sum: f32 = blurred
        .pixels()
        .map(|p| 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32)
        .sum();
    let mean = sum / (40.0 * 40.0);
    let dim = (ROOM_LIGHT / mean.max(1.0)).min(1.0);
    for p in blurred.pixels_mut() {
        let gray = 0.3 * p[0] as f32 + 0.59 * p[1] as f32 + 0.11 * p[2] as f32;
        for v in p.0.iter_mut() {
            *v = ((gray + (*v as f32 - gray) * ROOM_COLOR) * dim).clamp(0.0, 255.0) as u8;
        }
    }
    to_color_image(&blurred)
}

fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let hp = (h / 60.0).rem_euclid(6.0);
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = l - c / 2.0;
    (r + m, g + m, b + m)
}

/// The most prominent vivid colour of a cover, lifted so it reads well on
/// a dark background. `None` for black-and-white covers.
pub fn accent(rgb: &RgbImage) -> Option<Color32> {
    let small = image::imageops::resize(rgb, 24, 24, FilterType::Triangle);
    // Twelve hue buckets: weight and summed colour.
    let mut bins = [(0.0f32, 0.0f32, 0.0f32, 0.0f32); 12];
    let mut total = 0.0;
    for px in small.pixels() {
        let [r, g, b] = px.0.map(|c| f32::from(c) / 255.0);
        let (h, s, l) = rgb_to_hsl(r, g, b);
        if s < 0.22 || !(0.12..=0.9).contains(&l) {
            continue;
        }
        // Prefer saturated, mid-light colours.
        let w = s * (1.0 - (l - 0.5).abs() * 1.6).max(0.05);
        let bin = &mut bins[((h / 30.0) as usize).min(11)];
        bin.0 += w;
        bin.1 += r * w;
        bin.2 += g * w;
        bin.3 += b * w;
        total += w;
    }
    let best = bins.iter().max_by(|a, b| a.0.total_cmp(&b.0))?;
    if best.0 < 2.0 || total <= 0.0 {
        return None;
    }
    let (h, s, _) = rgb_to_hsl(best.1 / best.0, best.2 / best.0, best.3 / best.0);
    let (r, g, b) = hsl_to_rgb(h, s.clamp(0.4, 0.62), 0.69);
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(Color32::from_rgb(c(r), c(g), c(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hsl_round_trips() {
        for (r, g, b) in [(1.0, 0.0, 0.0), (0.2, 0.6, 0.4), (0.9, 0.9, 0.1)] {
            let (h, s, l) = rgb_to_hsl(r, g, b);
            let (r2, g2, b2) = hsl_to_rgb(h, s, l);
            assert!((r - r2).abs() < 1e-4 && (g - g2).abs() < 1e-4 && (b - b2).abs() < 1e-4);
        }
    }

    #[test]
    fn small_places_get_a_small_version() {
        let ctx = egui::Context::default();
        let textures: Vec<TextureHandle> = levels(RgbImage::new(THUMB, THUMB))
            .into_iter()
            .map(|image| ctx.load_texture("t", image, TextureOptions::LINEAR))
            .collect();
        let widths: Vec<usize> = textures.iter().map(|t| t.size()[0]).collect();
        assert_eq!(widths, [256, 128, 64]);
        let art = Art::new(&textures).unwrap();
        assert_eq!(art.at(34.0), textures[2].id());
        assert_eq!(art.at(76.0), textures[1].id());
        assert_eq!(art.at(153.0), textures[0].id());
        assert_eq!(art.at(400.0), textures[0].id());
    }

    #[test]
    fn grey_covers_have_no_accent() {
        let img = RgbImage::from_pixel(32, 32, image::Rgb([128, 128, 128]));
        assert_eq!(accent(&img), None);
    }

    #[test]
    fn red_covers_have_a_red_accent() {
        let img = RgbImage::from_pixel(32, 32, image::Rgb([200, 30, 30]));
        let a = accent(&img).unwrap();
        assert!(a.r() > a.g() && a.r() > a.b());
    }

    #[test]
    fn oversized_images_are_refused() {
        // A PNG header claiming 100000×100000 pixels.
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR");
        png.extend_from_slice(&100_000u32.to_be_bytes());
        png.extend_from_slice(&100_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        assert!(decode(&png).is_none());
    }
}
