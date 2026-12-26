use crate::core::svg::{Data, Handle};
use crate::core::{Color, Rectangle, Size};

use crate::fast::{self, Clip};
use resvg::usvg;
use rustc_hash::{FxHashMap, FxHashSet};
use tiny_skia::Transform;

use std::cell::RefCell;
use std::fs;
use std::panic;
use std::sync::Arc;

/// Upper bounds for parsed SVG trees and cached SVG rasters.
const MAX_TREES: usize = 256;
const MAX_RASTER_ENTRIES: usize = 128;
const MAX_RASTER_BYTES: usize = 64 * 1024 * 1024;

fn pixmap_bytes(size: Size<u32>) -> usize {
    (size.width as usize)
        .saturating_mul(size.height as usize)
        .saturating_mul(4)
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

    pub fn viewport_dimensions(&self, handle: &Handle) -> Size<u32> {
        self.cache
            .borrow_mut()
            .viewport_dimensions(handle)
            .unwrap_or(Size::new(0, 0))
    }

    pub fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        bounds: Rectangle,
        opacity: f32,
        pixels: &mut tiny_skia::PixmapMut<'_>,
        transform: Transform,
        clip_mask: Option<&tiny_skia::Mask>,
        clip: Clip,
    ) {
        if let Some((image, opaque)) = self.cache.borrow_mut().draw(
            handle,
            color,
            Size::new(
                (bounds.width * transform.sx) as u32,
                (bounds.height * transform.sy) as u32,
            ),
        ) {
            if opacity >= 1.0 {
                fast::blit(
                    pixels,
                    (bounds.x * transform.sx) as i32,
                    (bounds.y * transform.sy) as i32,
                    image,
                    opaque,
                    clip,
                );
                return;
            }

            pixels.draw_pixmap(
                (bounds.x * transform.sx) as i32,
                (bounds.y * transform.sy) as i32,
                image,
                &tiny_skia::PixmapPaint {
                    opacity,
                    ..tiny_skia::PixmapPaint::default()
                },
                Transform::default(),
                clip_mask,
            );
        }
    }

    pub fn trim_cache(&mut self) {
        self.cache.borrow_mut().trim();
    }
}

#[derive(Default)]
struct Cache {
    /// Frames since the last trim.
    frames: u32,
    trees: FxHashMap<u64, Option<resvg::usvg::Tree>>,
    tree_hits: FxHashSet<u64>,
    rasters: FxHashMap<RasterKey, (tiny_skia::Pixmap, bool)>,
    raster_hits: FxHashSet<RasterKey>,
    raster_bytes: usize,
    fontdb: Option<Arc<usvg::fontdb::Database>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    id: u64,
    color: Option<[u8; 4]>,
    size: Size<u32>,
}

impl Cache {
    fn load(&mut self, handle: &Handle) -> Option<&usvg::Tree> {
        let id = handle.id();

        // TODO: Reuse `cosmic-text` font database
        if self.fontdb.is_none() {
            let mut fontdb = usvg::fontdb::Database::new();
            fontdb.load_system_fonts();

            self.fontdb = Some(Arc::new(fontdb));
        }

        if !self.trees.contains_key(&id) {
            let options = usvg::Options {
                fontdb: self.fontdb.as_ref()?.clone(),
                ..usvg::Options::default()
            };

            let svg = match handle.data() {
                Data::Path(path) => {
                    fs::read_to_string(path).ok().and_then(|contents| {
                        usvg::Tree::from_str(&contents, &options).ok()
                    })
                }
                Data::Bytes(bytes) => {
                    usvg::Tree::from_data(bytes, &options).ok()
                }
            };

            self.make_tree_room();
            let _ = self.trees.insert(id, svg);
        }

        let _ = self.tree_hits.insert(id);
        self.trees.get(&id).and_then(Option::as_ref)
    }

    fn make_tree_room(&mut self) {
        while self.trees.len() >= MAX_TREES {
            let hit = self
                .trees
                .keys()
                .find(|id| !self.tree_hits.contains(id))
                .copied();
            let victim =
                hit.or_else(|| self.trees.keys().next().copied());
            let Some(victim) = victim else { break };
            let _ = self.trees.remove(&victim);
        }
    }

    fn viewport_dimensions(&mut self, handle: &Handle) -> Option<Size<u32>> {
        let tree = self.load(handle)?;
        let size = tree.size();

        Some(Size::new(size.width() as u32, size.height() as u32))
    }

    fn draw(
        &mut self,
        handle: &Handle,
        color: Option<Color>,
        size: Size<u32>,
    ) -> Option<(tiny_skia::PixmapRef<'_>, bool)> {
        if size.width == 0 || size.height == 0 {
            return None;
        }
        if pixmap_bytes(size) > MAX_RASTER_BYTES {
            return None;
        }

        let key = RasterKey {
            id: handle.id(),
            color: color.map(Color::into_rgba8),
            size,
        };

        if !self.rasters.contains_key(&key) {
            let tree = self.load(handle)?;

            let mut image = tiny_skia::Pixmap::new(size.width, size.height)?;

            let tree_size = tree.size().to_int_size();

            let target_size = if size.width > size.height {
                tree_size.scale_to_width(size.width)
            } else {
                tree_size.scale_to_height(size.height)
            };

            let transform = if let Some(target_size) = target_size {
                let tree_size = tree_size.to_size();
                let target_size = target_size.to_size();

                tiny_skia::Transform::from_scale(
                    target_size.width() / tree_size.width(),
                    target_size.height() / tree_size.height(),
                )
            } else {
                tiny_skia::Transform::default()
            };

            // SVG rendering can panic on malformed or complex vectors.
            // We catch panics to prevent crashes and continue gracefully.
            let render = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                resvg::render(tree, transform, &mut image.as_mut());
            }));

            if let Err(error) = render {
                log::warn!("SVG rendering for {handle:?} panicked: {error:?}");
            }

            if let Some([r, g, b, _]) = key.color {
                // Apply color filter
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    *pixel = bytemuck::cast(
                        tiny_skia::ColorU8::from_rgba(
                            b,
                            g,
                            r,
                            (*pixel >> 24) as u8,
                        )
                        .premultiply(),
                    );
                }
            } else {
                // Swap R and B channels for `softbuffer` presentation
                for pixel in
                    bytemuck::cast_slice_mut::<u8, u32>(image.data_mut())
                {
                    *pixel = *pixel & 0xFF00_FF00
                        | ((0x0000_00FF & *pixel) << 16)
                        | ((0x00FF_0000 & *pixel) >> 16);
                }
            }

            let opaque = fast::is_opaque(&image);
            let bytes = pixmap_bytes(Size::new(image.width(), image.height()));
            self.make_raster_room(bytes);
            if let Some((old, _)) = self.rasters.insert(key, (image, opaque)) {
                self.raster_bytes = self.raster_bytes.saturating_sub(pixmap_bytes(
                    Size::new(old.width(), old.height()),
                ));
            }
            self.raster_bytes = self.raster_bytes.saturating_add(bytes);
        }

        let _ = self.raster_hits.insert(key);
        self.rasters.get(&key).map(|(image, opaque)| (image.as_ref(), *opaque))
    }

    fn make_raster_room(&mut self, incoming: usize) {
        while self.rasters.len() >= MAX_RASTER_ENTRIES
            || self.raster_bytes.saturating_add(incoming) > MAX_RASTER_BYTES
        {
            let hit = self
                .rasters
                .keys()
                .find(|key| !self.raster_hits.contains(key))
                .copied();
            let victim =
                hit.or_else(|| self.rasters.keys().next().copied());
            let Some(victim) = victim else { break };
            if let Some((old, _)) = self.rasters.remove(&victim) {
                self.raster_bytes = self.raster_bytes.saturating_sub(pixmap_bytes(
                    Size::new(old.width(), old.height()),
                ));
            }
        }
    }

    fn trim(&mut self) {
        // A partial repaint leaves most pictures undrawn. Dropping them at once
        // meant rasterizing the wallpaper again whenever it came back.
        self.frames += 1;
        if self.frames < 300 {
            return;
        }
        self.frames = 0;

        self.trees.retain(|key, _| self.tree_hits.contains(key));
        self.rasters.retain(|key, _| self.raster_hits.contains(key));

        self.tree_hits.clear();
        self.raster_hits.clear();
        self.raster_bytes = self
            .rasters
            .values()
            .map(|(image, _)| pixmap_bytes(Size::new(image.width(), image.height())))
            .sum();
    }
}

impl std::fmt::Debug for Cache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("tree_hits", &self.tree_hits)
            .field("rasters", &self.rasters)
            .field("raster_hits", &self.raster_hits)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(index: usize) -> Handle {
        let source = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"1\" height=\"1\">\
             <rect width=\"1\" height=\"1\" fill=\"red\"/><!--{index}--></svg>"
        );
        Handle::from_memory(source.into_bytes())
    }

    #[test]
    fn raster_cache_respects_entry_limit() {
        let mut cache = Cache::default();

        for i in 0..(MAX_RASTER_ENTRIES + 5) {
            let handle = svg(i);
            assert!(
                cache.draw(&handle, None, Size::new(1, 1)).is_some(),
                "draw {i}"
            );
        }

        assert!(cache.rasters.len() <= MAX_RASTER_ENTRIES);
        assert!(cache.raster_bytes <= MAX_RASTER_BYTES);
        assert_eq!(
            cache.raster_bytes,
            cache
                .rasters
                .values()
                .map(|(image, _)| pixmap_bytes(Size::new(image.width(), image.height())))
                .sum::<usize>()
        );
    }

    #[test]
    fn raster_cache_rejects_oversized_targets_and_evicts_for_bytes() {
        let mut cache = Cache::default();
        let handle = svg(0);

        assert!(cache.draw(&handle, None, Size::new(1, 1)).is_some());
        assert_eq!(cache.raster_bytes, 4);

        let huge = Size::new(MAX_RASTER_BYTES as u32 / 4 + 1, 1);
        assert!(cache.draw(&handle, None, huge).is_none());
        assert_eq!(cache.rasters.len(), 1);
        assert_eq!(cache.raster_bytes, 4);

        cache.make_raster_room(MAX_RASTER_BYTES);
        assert!(cache.rasters.is_empty());
        assert_eq!(cache.raster_bytes, 0);
    }

    #[test]
    fn tree_cache_respects_entry_limit() {
        let mut cache = Cache::default();

        for i in 0..(MAX_TREES + 5) {
            let handle = svg(i);
            assert!(
                cache.viewport_dimensions(&handle).is_some(),
                "load {i}"
            );
        }

        assert!(cache.trees.len() <= MAX_TREES);
    }
}
