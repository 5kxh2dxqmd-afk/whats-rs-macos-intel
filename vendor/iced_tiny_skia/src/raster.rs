use crate::core::image as raster;
use crate::core::{Rectangle, Size};
use crate::fast::{self, Clip};
use crate::graphics;

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::collections::hash_map;
use std::sync::Arc;

/// Upper bounds for cached scaled pictures. More must fit than one window shows:
/// otherwise every frame scales them again.
const MAX_SCALED_ENTRIES: usize = 512;
const MAX_SCALED_BYTES: usize = 64 * 1024 * 1024;

fn pixmap_bytes(width: u32, height: u32) -> usize {
    (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4)
}

fn unreadable_pixels() -> raster::Error {
    raster::Error::Invalid(Arc::new(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "image pixels could not be read",
    )))
}

#[derive(Debug)]
pub struct Pipeline {
    cache: RefCell<Cache>,
}

impl Pipeline {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(Cache::default()),
        }
    }

    pub fn load(
        &self,
        handle: &raster::Handle,
    ) -> Result<raster::Allocation, raster::Error> {
        let mut cache = self.cache.borrow_mut();
        let image = cache.allocate(handle)?;

        #[allow(unsafe_code)]
        Ok(unsafe {
            raster::allocate(handle, Size::new(image.width(), image.height()))
        })
    }

    pub fn dimensions(&self, handle: &raster::Handle) -> Option<Size<u32>> {
        let mut cache = self.cache.borrow_mut();
        let image = cache.allocate(handle).ok()?;

        Some(Size::new(image.width(), image.height()))
    }

    pub fn draw(
        &mut self,
        handle: &raster::Handle,
        filter_method: raster::FilterMethod,
        bounds: Rectangle,
        shown: Rectangle,
        radius: [f32; 4],
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: tiny_skia::Transform,
        clip_mask: Option<&tiny_skia::Mask>,
        clip: Clip,
    ) {
        let mut cache = self.cache.borrow_mut();

        // Unrotated pictures are scaled once and then copied while they keep
        // their size, as when scrolling.
        if opacity >= 1.0 && transform.kx == 0.0 && transform.ky == 0.0 {
            // Only the part inside `shown` is kept, with its corners rounded.
            let Some(part) = bounds.intersection(&shown) else {
                return;
            };
            let place = |r: Rectangle| {
                (
                    (r.x * transform.sx + transform.tx).round() as i32,
                    (r.y * transform.sy + transform.ty).round() as i32,
                    (r.width * transform.sx).round() as u32,
                    (r.height * transform.sy).round() as u32,
                )
            };
            let (x, y, width, height) = place(part);
            let whole = place(bounds);
            let cut = Cut {
                size: Size::new(width, height),
                whole: Size::new(whole.2, whole.3),
                at: (whole.0 - x, whole.1 - y),
                radius: radius.map(|r| (r * transform.sx).round() as u32),
            };
            if let Some((scaled, opaque)) = cache.scaled(handle, cut, filter_method) {
                fast::blit(pixels, x, y, scaled, opaque, clip);
            }
            return;
        }

        let Ok(image) = cache.allocate(handle) else {
            return;
        };

        let width_scale = bounds.width / image.width() as f32;
        let height_scale = bounds.height / image.height() as f32;

        let transform = transform.pre_scale(width_scale, height_scale);

        let quality = match filter_method {
            raster::FilterMethod::Linear => tiny_skia::FilterQuality::Bilinear,
            raster::FilterMethod::Nearest => tiny_skia::FilterQuality::Nearest,
        };

        pixels.draw_pixmap(
            (bounds.x / width_scale) as i32,
            (bounds.y / height_scale) as i32,
            image,
            &tiny_skia::PixmapPaint {
                quality,
                opacity,
                ..Default::default()
            },
            transform,
            clip_mask,
        );
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

/// What is shown of a picture, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Cut {
    size: Size<u32>,
    whole: Size<u32>,
    /// Where the whole picture starts, from the corner of the shown part.
    at: (i32, i32),
    radius: [u32; 4],
}

#[derive(Debug, Default)]
struct Cache {
    /// Frames since the last trim.
    frames: u32,
    entries: FxHashMap<raster::Id, Result<Entry, raster::Error>>,
    hits: FxHashSet<raster::Id>,
    scaled: FxHashMap<(raster::Id, Cut), (tiny_skia::Pixmap, bool)>,
    scaled_hits: FxHashSet<(raster::Id, Cut)>,
    scaled_bytes: usize,
}

impl Cache {
    fn scaled(
        &mut self,
        handle: &raster::Handle,
        cut: Cut,
        filter_method: raster::FilterMethod,
    ) -> Option<(tiny_skia::PixmapRef<'_>, bool)> {
        let key = (handle.id(), cut);
        let size = cut.size;

        if !self.scaled.contains_key(&key) {
            let bytes = pixmap_bytes(size.width, size.height);
            if bytes > MAX_SCALED_BYTES {
                return None;
            }
            let image = self.allocate(handle).ok()?;
            let mut scaled = tiny_skia::Pixmap::new(size.width, size.height)?;
            scaled.draw_pixmap(
                0,
                0,
                image,
                &tiny_skia::PixmapPaint {
                    quality: match filter_method {
                        raster::FilterMethod::Linear => {
                            tiny_skia::FilterQuality::Bilinear
                        }
                        raster::FilterMethod::Nearest => {
                            tiny_skia::FilterQuality::Nearest
                        }
                    },
                    ..Default::default()
                },
                tiny_skia::Transform::from_scale(
                    cut.whole.width as f32 / image.width() as f32,
                    cut.whole.height as f32 / image.height() as f32,
                )
                .post_translate(cut.at.0 as f32, cut.at.1 as f32),
                None,
            );
            if cut.radius != [0; 4] {
                let area = Rectangle::with_size(Size::new(size.width as f32, size.height as f32));
                let most = area.width.min(area.height) / 2.0;
                let corners = crate::engine::rounded_rectangle(area, cut.radius.map(|r| (r as f32).min(most)));
                let mut mask = tiny_skia::Mask::new(size.width, size.height)?;
                mask.fill_path(&corners, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
                scaled.apply_mask(&mask);
            }
            let opaque = fast::is_opaque(&scaled);
            self.make_scaled_room(bytes);
            if let Some((old, _)) = self.scaled.insert(key, (scaled, opaque)) {
                self.scaled_bytes = self.scaled_bytes.saturating_sub(pixmap_bytes(
                    old.width(),
                    old.height(),
                ));
            }
            self.scaled_bytes = self.scaled_bytes.saturating_add(bytes);
        }

        let _ = self.hits.insert(key.0);
        let _ = self.scaled_hits.insert(key);
        self.scaled.get(&key).map(|(image, opaque)| (image.as_ref(), *opaque))
    }

    fn make_scaled_room(&mut self, incoming: usize) {
        while self.scaled.len() >= MAX_SCALED_ENTRIES
            || self.scaled_bytes.saturating_add(incoming) > MAX_SCALED_BYTES
        {
            let hit = self
                .scaled
                .keys()
                .find(|key| !self.scaled_hits.contains(key))
                .copied();
            let victim = hit.or_else(|| self.scaled.keys().next().copied());
            let Some(victim) = victim else { break };
            if let Some((old, _)) = self.scaled.remove(&victim) {
                self.scaled_bytes = self
                    .scaled_bytes
                    .saturating_sub(pixmap_bytes(old.width(), old.height()));
            }
        }
    }

    fn decode(
        image: graphics::image::Buffer,
    ) -> Result<Entry, raster::Error> {
        let width = image.width();
        let height = image.height();
        if width == 0 || height == 0 {
            return Err(raster::Error::Empty);
        }

        let len = usize::try_from(width)
            .ok()
            .and_then(|w| {
                usize::try_from(height)
                    .ok()
                    .and_then(|h| w.checked_mul(h))
            })
            .ok_or(raster::Error::OutOfMemory)?;

        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(len)
            .map_err(|_| raster::Error::OutOfMemory)?;

        for pixel in image.pixels() {
            let [r, g, b, a] = pixel.0;

            buffer.push(bytemuck::cast(
                tiny_skia::ColorU8::from_rgba(b, g, r, a).premultiply(),
            ));
        }

        Ok(Entry { width, height, pixels: buffer })
    }

    pub fn allocate(
        &mut self,
        handle: &raster::Handle,
    ) -> Result<tiny_skia::PixmapRef<'_>, raster::Error> {
        let id = handle.id();

        if let hash_map::Entry::Vacant(entry) = self.entries.entry(id) {
            let loaded =
                graphics::image::load(handle).and_then(Self::decode);
            let error = loaded.as_ref().err().cloned();
            let _ = entry.insert(loaded);
            if let Some(error) = error {
                return Err(error);
            }
        }

        let _ = self.hits.insert(id);

        let entry =
            self.entries.get(&id).ok_or_else(unreadable_pixels)?;
        match entry {
            Ok(entry) => tiny_skia::PixmapRef::from_bytes(
                bytemuck::cast_slice(&entry.pixels),
                entry.width,
                entry.height,
            )
            .ok_or_else(unreadable_pixels),
            Err(error) => Err(error.clone()),
        }
    }

    fn trim(&mut self) {
        // A partial repaint leaves most pictures undrawn, so keep the ones seen
        // recently. The window is short because a live video call draws a new
        // image handle every frame: 300 frames would hold hundreds of megabytes
        // of decoded, screen-sized pictures.
        self.frames += 1;
        if self.frames < 8 {
            return;
        }
        self.frames = 0;

        self.entries.retain(|key, _| self.hits.contains(key));
        self.hits.clear();
        self.scaled.retain(|key, _| self.scaled_hits.contains(key));
        self.scaled_hits.clear();
        self.scaled_bytes = self
            .scaled
            .values()
            .map(|(image, _)| pixmap_bytes(image.width(), image.height()))
            .sum();
    }
}

#[derive(Debug)]
struct Entry {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::image as raster;

    fn cut(at: i32) -> Cut {
        Cut {
            size: Size::new(1, 1),
            whole: Size::new(1, 1),
            at: (at, 0),
            radius: [0; 4],
        }
    }

    #[test]
    fn failed_allocations_return_errors_on_every_frame() {
        let mut cache = Cache::default();
        let handle = raster::Handle::from_bytes(vec![0, 1, 2, 3]);

        assert!(cache.allocate(&handle).is_err());
        assert!(matches!(cache.entries.get(&handle.id()), Some(Err(_))));

        for _ in 0..4 {
            assert!(cache.allocate(&handle).is_err());
        }
    }

    #[test]
    fn scaled_cache_respects_entry_limit() {
        let mut cache = Cache::default();
        let handle =
            raster::Handle::from_rgba(1, 1, vec![255, 0, 0, 255]);

        for i in 0..(MAX_SCALED_ENTRIES as i32 + 5) {
            assert!(
                cache
                    .scaled(&handle, cut(i), raster::FilterMethod::Linear)
                    .is_some()
            );
        }

        assert!(cache.scaled.len() <= MAX_SCALED_ENTRIES);
        assert!(cache.scaled_bytes <= MAX_SCALED_BYTES);
        assert_eq!(
            cache.scaled_bytes,
            cache
                .scaled
                .values()
                .map(|(image, _)| pixmap_bytes(image.width(), image.height()))
                .sum::<usize>()
        );
    }

    #[test]
    fn scaled_cache_rejects_oversized_entries_and_evicts_for_bytes() {
        let mut cache = Cache::default();
        let handle =
            raster::Handle::from_rgba(1, 1, vec![255, 0, 0, 255]);

        let huge = Cut {
            size: Size::new(MAX_SCALED_BYTES as u32 / 4 + 1, 1),
            whole: Size::new(1, 1),
            at: (0, 0),
            radius: [0; 4],
        };
        assert!(
            cache
                .scaled(&handle, huge, raster::FilterMethod::Linear)
                .is_none()
        );
        assert!(cache.scaled.is_empty());

        assert!(cache.scaled(&handle, cut(0), raster::FilterMethod::Linear).is_some());
        assert_eq!(cache.scaled_bytes, 4);

        cache.make_scaled_room(MAX_SCALED_BYTES);
        assert!(cache.scaled.is_empty());
        assert_eq!(cache.scaled_bytes, 0);
    }
}
