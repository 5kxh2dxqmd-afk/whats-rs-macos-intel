use crate::core::image as raster;
use crate::core::{Rectangle, Size};
use crate::fast::{self, Clip};
use crate::graphics;

use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::RefCell;
use std::collections::hash_map;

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
    entries: FxHashMap<raster::Id, Option<Entry>>,
    hits: FxHashSet<raster::Id>,
    scaled: FxHashMap<(raster::Id, Cut), (tiny_skia::Pixmap, bool)>,
    scaled_hits: FxHashSet<(raster::Id, Cut)>,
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
            let _ = self.scaled.insert(key, (scaled, opaque));
        }

        let _ = self.hits.insert(key.0);
        let _ = self.scaled_hits.insert(key);
        self.scaled.get(&key).map(|(image, opaque)| (image.as_ref(), *opaque))
    }

    pub fn allocate(
        &mut self,
        handle: &raster::Handle,
    ) -> Result<tiny_skia::PixmapRef<'_>, raster::Error> {
        let id = handle.id();

        if let hash_map::Entry::Vacant(entry) = self.entries.entry(id) {
            let image = match graphics::image::load(handle) {
                Ok(image) => image,
                Err(error) => {
                    let _ = entry.insert(None);

                    return Err(error);
                }
            };

            if image.width() == 0 || image.height() == 0 {
                return Err(raster::Error::Empty);
            }

            let mut buffer =
                vec![0u32; image.width() as usize * image.height() as usize];

            for (i, pixel) in image.pixels().enumerate() {
                let [r, g, b, a] = pixel.0;

                buffer[i] = bytemuck::cast(
                    tiny_skia::ColorU8::from_rgba(b, g, r, a).premultiply(),
                );
            }

            let _ = entry.insert(Some(Entry {
                width: image.width(),
                height: image.height(),
                pixels: buffer,
            }));
        }

        let _ = self.hits.insert(id);

        Ok(self
            .entries
            .get(&id)
            .unwrap()
            .as_ref()
            .map(|entry| {
                tiny_skia::PixmapRef::from_bytes(
                    bytemuck::cast_slice(&entry.pixels),
                    entry.width,
                    entry.height,
                )
                .expect("Build pixmap from image bytes")
            })
            .expect("Image should be allocated"))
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
    }
}

#[derive(Debug)]
struct Entry {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}
