//! Pictures of plugin editors, shown in the chains so each plugin is known
//! at a glance.
//!
//! A picture is taken of an editor window while it is open (see
//! `editor_window`) and kept per kind of plugin, so every copy of a plugin
//! shows it, in this session and the next: each is saved as a PNG in the
//! application's data folder. They belong to this computer, not to the
//! session; a session opened elsewhere gets its pictures as editors are
//! opened there.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Rect, TextureHandle, TextureId, TextureOptions, Vec2};
use olh_core::plugin::PluginFormat;

/// How wide a picture is kept: twice the width of a strip, so it stays
/// sharp on a Retina screen.
pub const KEEP_WIDTH: usize = 400;
/// Pictures taller than this, for its width, are cut at the bottom: what
/// is shown is the top of an editor, where its name and maker usually are.
pub const KEEP_HEIGHT: usize = 600;

/// An image in straight (not premultiplied) RGBA, row by row from the top.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

impl Picture {
    pub fn new(width: usize, height: usize, rgba: Vec<u8>) -> Option<Self> {
        (width > 0 && height > 0 && rgba.len() == width * height * 4).then_some(Self {
            width,
            height,
            rgba,
        })
    }

    fn pixel(&self, x: usize, y: usize) -> &[u8] {
        let at = (y * self.width + x) * 4;
        &self.rgba[at..at + 4]
    }

    /// Only these rows, from `top`.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub fn rows(&self, top: usize, count: usize) -> Option<Self> {
        let top = top.min(self.height);
        let count = count.min(self.height - top);
        let row = self.width * 4;
        Self::new(
            self.width,
            count,
            self.rgba[top * row..(top + count) * row].to_vec(),
        )
    }

    /// Made `width` wide (never wider than it is), each pixel the average
    /// of those it covers; then cut to `max_height`.
    pub fn scaled_to_width(&self, width: usize, max_height: usize) -> Self {
        let width = width.clamp(1, self.width);
        let scale = self.width as f64 / width as f64;
        let height = ((self.height as f64 / scale).round() as usize).max(1);
        let kept = height.min(max_height.max(1));
        let mut rgba = Vec::with_capacity(width * kept * 4);
        for y in 0..kept {
            let y0 = (y as f64 * scale) as usize;
            let y1 = (((y + 1) as f64 * scale) as usize).clamp(y0 + 1, self.height);
            for x in 0..width {
                let x0 = (x as f64 * scale) as usize;
                let x1 = (((x + 1) as f64 * scale) as usize).clamp(x0 + 1, self.width);
                // Weighted by alpha, so transparent edges do not darken.
                let mut sum = [0u64; 4];
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let p = self.pixel(sx, sy);
                        let a = p[3] as u64;
                        sum[0] += p[0] as u64 * a;
                        sum[1] += p[1] as u64 * a;
                        sum[2] += p[2] as u64 * a;
                        sum[3] += a;
                    }
                }
                let count = ((y1 - y0) * (x1 - x0)) as u64;
                let colour = |i: usize| sum[i].checked_div(sum[3]).unwrap_or(0) as u8;
                rgba.extend_from_slice(&[colour(0), colour(1), colour(2), (sum[3] / count) as u8]);
            }
        }
        Self {
            width,
            height: kept,
            rgba,
        }
    }

    /// Whether there is nothing to see: transparent, or one colour all over
    /// (what an editor drawn on the graphics card can give when its window
    /// is copied the old way).
    pub fn is_blank(&self) -> bool {
        let first = self.pixel(0, 0);
        let mut differs = 0usize;
        let mut opaque = 0usize;
        for p in self.rgba.chunks_exact(4) {
            if p[3] > 16 {
                opaque += 1;
            }
            let distance = (0..3)
                .map(|i| (p[i] as i32 - first[i] as i32).unsigned_abs())
                .max()
                .unwrap_or(0);
            if distance > 12 {
                differs += 1;
            }
        }
        let pixels = self.width * self.height;
        // Fewer than one pixel in two hundred differs: a flat field.
        opaque * 2 < pixels || differs * 200 < pixels
    }

    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&self.rgba)
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// One of the pictures this program writes: 8-bit RGBA.
    pub fn from_png(bytes: &[u8]) -> Option<Self> {
        let decoder = png::Decoder::new(Cursor::new(bytes));
        let mut reader = decoder.read_info().ok()?;
        let mut buffer = vec![0; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buffer).ok()?;
        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return None;
        }
        buffer.truncate(info.buffer_size());
        Self::new(info.width as usize, info.height as usize, buffer)
    }

    fn color_image(&self) -> egui::ColorImage {
        egui::ColorImage::from_rgba_unmultiplied([self.width, self.height], &self.rgba)
    }
}

/// Of a window `frame_height` points high whose content (the editor) is
/// `content_height` points high under its title bar, the rows of an image
/// of the whole window `image_height` pixels high that show the content.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn content_rows(image_height: usize, frame_height: f64, content_height: f64) -> (usize, usize) {
    if frame_height <= 0.0 || content_height <= 0.0 || content_height >= frame_height {
        return (0, image_height);
    }
    let scale = image_height as f64 / frame_height;
    let top = ((frame_height - content_height) * scale).round() as usize;
    (top.min(image_height), image_height - top.min(image_height))
}

/// The part of a picture `image` big to show in a band `band` big: the
/// whole width, from the top, as much as the band's shape takes. In the
/// texture's coordinates (0 to 1).
pub fn band_uv(image: Vec2, band: Vec2) -> Rect {
    if image.x <= 0.0 || image.y <= 0.0 || band.x <= 0.0 || band.y <= 0.0 {
        return Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let shown_height = image.x * band.y / band.x;
    if shown_height <= image.y {
        Rect::from_min_max(
            egui::pos2(0.0, 0.0),
            egui::pos2(1.0, shown_height / image.y),
        )
    } else {
        // Wider than the picture's shape: the middle of its width.
        let shown_width = image.y * band.x / band.y;
        let side = (1.0 - shown_width / image.x) / 2.0;
        Rect::from_min_max(egui::pos2(side, 0.0), egui::pos2(1.0 - side, 1.0))
    }
}

/// The name a kind of plugin's picture is kept under: readable, safe as a
/// file name, and unique.
pub fn picture_key(format: PluginFormat, id: &str) -> String {
    let tag = match format {
        PluginFormat::Builtin => "builtin",
        PluginFormat::AudioUnit => "au",
        PluginFormat::Vst3 => "vst3",
        PluginFormat::Clap => "clap",
    };
    let readable: String = id
        .chars()
        .take(48)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    // FNV-1a: two ids that read alike once tidied stay apart.
    let mut hash: u32 = 0x811c_9dc5;
    for byte in format!("{tag}:{id}").bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{tag}-{readable}-{hash:08x}")
}

enum Entry {
    /// Looked for, and there is none.
    None,
    Shown {
        texture: TextureHandle,
        size: Vec2,
        picture: Picture,
    },
}

/// Every plugin kind's picture, loaded when first asked for.
pub struct Thumbnails {
    ctx: egui::Context,
    folder: Option<PathBuf>,
    entries: HashMap<String, Entry>,
}

impl Thumbnails {
    pub fn new(ctx: egui::Context, folder: Option<PathBuf>) -> Self {
        Self {
            ctx,
            folder,
            entries: HashMap::new(),
        }
    }

    /// Where they are kept on this computer.
    pub fn default_folder() -> Option<PathBuf> {
        dirs::data_dir().map(|dir| dir.join("OpenLiveHost").join("Thumbnails"))
    }

    fn file(&self, key: &str) -> Option<PathBuf> {
        self.folder
            .as_ref()
            .map(|folder| folder.join(format!("{key}.png")))
    }

    fn show(&mut self, key: &str, picture: Picture) {
        let texture = self.ctx.load_texture(
            format!("thumbnail-{key}"),
            picture.color_image(),
            TextureOptions::LINEAR,
        );
        let size = Vec2::new(picture.width as f32, picture.height as f32);
        self.entries.insert(
            key.to_string(),
            Entry::Shown {
                texture,
                size,
                picture,
            },
        );
    }

    /// The picture of a kind of plugin, as a texture and its size.
    pub fn get(&mut self, key: &str) -> Option<(TextureId, Vec2)> {
        if !self.entries.contains_key(key) {
            let loaded = self
                .file(key)
                .and_then(|path| std::fs::read(path).ok())
                .and_then(|bytes| Picture::from_png(&bytes));
            match loaded {
                Some(picture) => self.show(key, picture),
                None => {
                    self.entries.insert(key.to_string(), Entry::None);
                }
            }
        }
        match self.entries.get(key)? {
            Entry::Shown { texture, size, .. } => Some((texture.id(), *size)),
            Entry::None => None,
        }
    }

    /// A new picture of a kind of plugin: made the size kept, shown, and
    /// saved (on a thread of its own, so the interface does not wait).
    /// Returns false if it was blank or no different, and so not kept.
    pub fn store(&mut self, key: &str, picture: &Picture) -> bool {
        if picture.is_blank() {
            log::debug!("thumbnail for {key} is blank; not kept");
            return false;
        }
        let picture = picture.scaled_to_width(KEEP_WIDTH, KEEP_HEIGHT);
        if let Some(Entry::Shown { picture: was, .. }) = self.entries.get(key) {
            if *was == picture {
                return false;
            }
        }
        if let Some(path) = self.file(key) {
            let saved = picture.clone();
            std::thread::spawn(move || {
                if let Err(err) = save(&path, &saved) {
                    log::warn!("could not save thumbnail {}: {err}", path.display());
                }
            });
        }
        log::info!(
            "thumbnail kept for {key} ({}×{})",
            picture.width,
            picture.height
        );
        self.show(key, picture);
        true
    }

    /// Forget a kind of plugin's picture, here and on disk.
    pub fn remove(&mut self, key: &str) {
        self.entries.insert(key.to_string(), Entry::None);
        if let Some(path) = self.file(key) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn save(path: &Path, picture: &Picture) -> Result<(), String> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    let bytes = picture.to_png()?;
    // Written whole, then put in place: never half a file.
    let partial = path.with_extension("png.part");
    std::fs::write(&partial, bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&partial, path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture with a header band of one colour over a body of another,
    /// and a light square in the body.
    fn editor(width: usize, height: usize) -> Picture {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let header = y < height / 4;
                let square = (width / 3..width / 2).contains(&x)
                    && (height / 2..height * 3 / 4).contains(&y);
                let c = if header {
                    [200, 40, 40, 255]
                } else if square {
                    [240, 240, 240, 255]
                } else {
                    [30, 30, 30, 255]
                };
                rgba.extend_from_slice(&c);
            }
        }
        Picture::new(width, height, rgba).unwrap()
    }

    #[test]
    fn pictures_are_made_smaller_by_averaging() {
        let big = editor(800, 600);
        let small = big.scaled_to_width(400, 1000);
        assert_eq!((small.width, small.height), (400, 300));
        assert_eq!(small.pixel(10, 10), &[200, 40, 40, 255]);
        assert_eq!(small.pixel(10, 200), &[30, 30, 30, 255]);
        // Never made bigger; cut at the bottom when too tall.
        let same = big.scaled_to_width(2000, 100);
        assert_eq!((same.width, same.height), (800, 100));
        // Transparent pixels do not darken their neighbours.
        let half = Picture::new(2, 1, vec![255, 255, 255, 255, 0, 0, 0, 0]).unwrap();
        let one = half.scaled_to_width(1, 10);
        assert_eq!(&one.rgba, &[255, 255, 255, 127]);
    }

    #[test]
    fn blank_pictures_are_recognised() {
        assert!(!editor(100, 80).is_blank());
        let black = Picture::new(50, 50, [0, 0, 0, 255].repeat(2500)).unwrap();
        assert!(black.is_blank());
        let clear = Picture::new(50, 50, vec![0; 50 * 50 * 4]).unwrap();
        assert!(clear.is_blank());
    }

    #[test]
    fn pictures_go_through_png() {
        let picture = editor(64, 48);
        let png = picture.to_png().unwrap();
        assert_eq!(Picture::from_png(&png), Some(picture));
        assert_eq!(Picture::from_png(b"not a png"), None);
    }

    #[test]
    fn the_title_bar_is_left_out() {
        // A window 528 points high whose editor is 500: at 2x, 56 pixel
        // rows of title bar.
        assert_eq!(content_rows(1056, 528.0, 500.0), (56, 1000));
        // No frame known: all of it.
        assert_eq!(content_rows(100, 0.0, 0.0), (0, 100));
        let window = editor(10, 20);
        let content = window.rows(5, 100).unwrap();
        assert_eq!((content.width, content.height), (10, 15));
    }

    #[test]
    fn a_band_shows_the_top_of_a_picture() {
        // 400 by 300 in a band 200 by 50: the band's shape takes 100 of
        // the 300 rows, the top third.
        let uv = band_uv(Vec2::new(400.0, 300.0), Vec2::new(200.0, 50.0));
        assert_eq!(uv.min, egui::pos2(0.0, 0.0));
        assert!((uv.max.y - 1.0 / 3.0).abs() < 1e-6, "{uv:?}");
        assert_eq!(uv.max.x, 1.0);
        // A wide, short picture: the middle of its width.
        let uv = band_uv(Vec2::new(1000.0, 50.0), Vec2::new(200.0, 50.0));
        assert!((uv.min.x - 0.4).abs() < 1e-6 && (uv.max.x - 0.6).abs() < 1e-6);
        assert_eq!((uv.min.y, uv.max.y), (0.0, 1.0));
    }

    #[test]
    fn keys_are_safe_file_names_and_unique() {
        let a = picture_key(PluginFormat::AudioUnit, "aufx:Dly1:Acme");
        assert!(a.starts_with("au-aufx_Dly1_Acme-"));
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c)));
        let b = picture_key(PluginFormat::AudioUnit, "aufx/Dly1/Acme");
        assert_ne!(a, b);
        assert_ne!(
            picture_key(PluginFormat::Vst3, "X"),
            picture_key(PluginFormat::Clap, "X")
        );
    }

    #[test]
    fn pictures_are_kept_on_disk_per_kind() {
        let folder = std::env::temp_dir().join(format!("olh-thumbs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let ctx = egui::Context::default();
        let key = picture_key(PluginFormat::Vst3, "ABCDEF");
        let mut thumbnails = Thumbnails::new(ctx.clone(), Some(folder.clone()));
        assert!(thumbnails.get(&key).is_none());
        assert!(thumbnails.store(&key, &editor(800, 500)));
        let (_, size) = thumbnails.get(&key).unwrap();
        assert_eq!(size, Vec2::new(400.0, 250.0));
        // The same again is not kept again; a blank one never is.
        assert!(!thumbnails.store(&key, &editor(800, 500)));
        let black = Picture::new(50, 50, [0, 0, 0, 255].repeat(2500)).unwrap();
        assert!(!thumbnails.store(&key, &black));
        // Saved on a thread: wait for the file, then load it afresh.
        let file = folder.join(format!("{key}.png"));
        for _ in 0..200 {
            if file.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let mut again = Thumbnails::new(ctx, Some(folder.clone()));
        assert_eq!(again.get(&key).map(|(_, s)| s), Some(size));
        again.remove(&key);
        assert!(again.get(&key).is_none());
        assert!(!file.exists());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
