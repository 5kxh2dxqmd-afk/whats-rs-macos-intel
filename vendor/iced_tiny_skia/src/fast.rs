//! Dak: cheaper paths for software rendering.
//!
//! Upstream clears and re-rasterizes a full-window mask for every clip change
//! and blends every pixmap through tiny-skia's general pipeline. Clips here are
//! always rectangles, so most drawing can be clipped with integer arithmetic.
use crate::core::Rectangle;

/// A clip in whole pixels, half open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Clip {
    /// The pixels whose centre is inside `bounds`, like a non-antialiased fill.
    pub fn new(bounds: Rectangle, width: u32, height: u32) -> Self {
        let edge = |v: f32, max: u32| (v.round().max(0.0) as i32).min(max as i32);
        Self {
            x0: edge(bounds.x, width),
            y0: edge(bounds.y, height),
            x1: edge(bounds.x + bounds.width, width),
            y1: edge(bounds.y + bounds.height, height),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn rectangle(&self) -> Rectangle {
        Rectangle {
            x: self.x0 as f32,
            y: self.y0 as f32,
            width: (self.x1 - self.x0).max(0) as f32,
            height: (self.y1 - self.y0).max(0) as f32,
        }
    }

    fn fill(&self, mask: &mut tiny_skia::Mask, value: u8) {
        if self.is_empty() {
            return;
        }
        let stride = mask.width() as usize;
        for y in self.y0 as usize..self.y1 as usize {
            mask.data_mut()[y * stride + self.x0 as usize..y * stride + self.x1 as usize].fill(value);
        }
    }
}

/// Makes `mask` let only `bounds` through, touching only what changed since
/// `current`, the clip it already holds (`None` when unknown).
pub fn set_mask(mask: &mut tiny_skia::Mask, current: &mut Option<Clip>, bounds: Rectangle) {
    let next = Clip::new(bounds, mask.width(), mask.height());
    if *current == Some(next) {
        return;
    }
    match current {
        Some(old) => old.fill(mask, 0),
        None => mask.clear(),
    }
    next.fill(mask, 255);
    *current = Some(next);
}

/// Everything a quad paints: itself and its shadow.
pub fn reach(quad: &crate::core::renderer::Quad) -> Rectangle {
    let shadow = quad.shadow;
    if shadow.color.a <= 0.0 {
        return quad.bounds;
    }
    quad.bounds.union(&((quad.bounds + shadow.offset).expand(shadow.blur_radius)))
}

/// Whether every pixel is fully opaque, so that `blit` may copy.
pub fn is_opaque(pixmap: &tiny_skia::Pixmap) -> bool {
    pixmap.data().chunks_exact(4).all(|pixel| pixel[3] == 255)
}

/// Draws a premultiplied pixmap 1:1, source over, inside `clip`.
pub fn blit(pixels: &mut tiny_skia::PixmapMut<'_>, x: i32, y: i32, source: tiny_skia::PixmapRef<'_>, opaque: bool, clip: Clip) {
    let (w, h) = (source.width() as i32, source.height() as i32);
    let (x0, y0) = (x.max(clip.x0).max(0), y.max(clip.y0).max(0));
    let x1 = (x + w).min(clip.x1).min(pixels.width() as i32);
    let y1 = (y + h).min(clip.y1).min(pixels.height() as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let stride = pixels.width() as usize * 4;
    let from: &[u8] = source.data();
    let to = pixels.data_mut();
    let length = (x1 - x0) as usize * 4;
    for row in y0..y1 {
        let s = ((row - y) as usize * w as usize + (x0 - x) as usize) * 4;
        let d = row as usize * stride + x0 as usize * 4;
        if opaque {
            to[d..d + length].copy_from_slice(&from[s..s + length]);
            continue;
        }
        // Eight pixels at a time, since drawings and glyphs are mostly empty.
        for (d, s) in to[d..d + length].chunks_mut(32).zip(from[s..s + length].chunks(32)) {
            if s.iter().fold(0, |any, byte| any | byte) == 0 {
                continue;
            }
            for (d, s) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
                over(d, u32::from_ne_bytes([s[0], s[1], s[2], s[3]]));
            }
        }
    }
}

/// Source over for one premultiplied pixel whose alpha is the last byte.
fn over(d: &mut [u8], s: u32) {
    let a = s.to_ne_bytes()[3] as u32;
    let blended = if a == 255 {
        s
    } else if s == 0 {
        return;
    } else {
        // Two channels at a time, each rounded like x / 255.
        let under = u32::from_ne_bytes([d[0], d[1], d[2], d[3]]);
        let k = 255 - a;
        let even = (under & 0x00FF_00FF) * k + 0x0080_0080;
        let odd = ((under >> 8) & 0x00FF_00FF) * k + 0x0080_0080;
        let even = ((even + ((even >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
        let odd = odd.wrapping_add((odd >> 8) & 0x00FF_00FF) & 0xFF00_FF00;
        s.wrapping_add(even | odd)
    };
    d.copy_from_slice(&blended.to_ne_bytes());
}

/// Fills an axis-aligned rectangle with antialiased edges inside `clip`.
/// (tiny-skia 0.11 panics on some thin fractional rectangles.)
pub fn fill(pixels: &mut tiny_skia::PixmapMut<'_>, area: Rectangle, color: tiny_skia::Color, clip: Clip) {
    let (right, bottom) = (area.x + area.width, area.y + area.height);
    let x0 = (area.x.floor() as i32).max(clip.x0);
    let x1 = (right.ceil() as i32).min(clip.x1).min(pixels.width() as i32);
    let y0 = (area.y.floor() as i32).max(clip.y0);
    let y1 = (bottom.ceil() as i32).min(clip.y1).min(pixels.height() as i32);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let shade = |coverage: f32| {
        let mut color = color;
        color.apply_opacity(coverage);
        let c = color.premultiply().to_color_u8();
        u32::from_ne_bytes([c.red(), c.green(), c.blue(), c.alpha()])
    };
    let covered = |at: i32, from: f32, to: f32| (to.min(at as f32 + 1.0) - from.max(at as f32)).clamp(0.0, 1.0);
    let stride = pixels.width() as usize * 4;
    for y in y0..y1 {
        let vertical = covered(y, area.y, bottom);
        let row = &mut pixels.data_mut()[y as usize * stride..][x0 as usize * 4..x1 as usize * 4];
        let count = (x1 - x0) as usize;
        let ends = [(0, x0), (count - 1, x1 - 1)];
        let mut inner = 0..count;
        for (i, x) in ends.into_iter().take(if count == 1 { 1 } else { 2 }) {
            let horizontal = covered(x, area.x, right);
            if horizontal < 1.0 {
                over(&mut row[i * 4..i * 4 + 4], shade(horizontal * vertical));
                if i == 0 { inner.start = 1 } else { inner.end = i }
            }
        }
        if inner.is_empty() {
            continue;
        }
        let solid = shade(vertical);
        let bytes = solid.to_ne_bytes();
        let row = &mut row[inner.start * 4..inner.end * 4];
        if bytes[3] == 255 {
            row.chunks_exact_mut(4).for_each(|d| d.copy_from_slice(&bytes));
        } else {
            row.chunks_exact_mut(4).for_each(|d| over(d, solid));
        }
    }
}

/// Joins damage so that no pixel is painted twice and regions too close to be
/// worth a pass of their own share one.
pub fn group(damage: Vec<Rectangle>, bounds: Rectangle) -> Vec<Rectangle> {
    const EXTRA: f32 = 20_000.0;
    let mut out: Vec<Rectangle> = Vec::new();
    for region in damage {
        let Some(mut region) = region.intersection(&bounds) else { continue };
        if region.width < 1.0 || region.height < 1.0 {
            continue;
        }
        while let Some(i) = out.iter().position(|other| {
            other.intersects(&region)
                || other.union(&region).area() - other.area() - region.area() <= EXTRA
        }) {
            region = region.union(&out.swap_remove(i));
        }
        out.push(region);
    }
    out
}

/// The runs that differ between two lists. When something was added or removed,
/// everything after it only moved, so compare from both ends instead of by index.
pub fn changed<'a, T>(previous: &'a [T], current: &'a [T], equal: impl Fn(&T, &T) -> bool) -> (&'a [T], &'a [T]) {
    if previous.len() == current.len() {
        return (previous, current);
    }
    let start = previous.iter().zip(current).take_while(|(a, b)| equal(a, b)).count();
    let (previous, current) = (&previous[start..], &current[start..]);
    let end = previous.iter().rev().zip(current.iter().rev()).take_while(|(a, b)| equal(a, b)).count();
    (&previous[..previous.len() - end], &current[..current.len() - end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
        Rectangle { x, y, width, height }
    }

    #[test]
    fn grouped_damage_never_overlaps_and_covers_everything() {
        let all = rect(0.0, 0.0, 2000.0, 2000.0);
        let input: Vec<_> = (0..60).map(|i| rect((i * 37 % 1500) as f32, (i * 91 % 1700) as f32, 60.0 + i as f32 * 3.0, 40.0)).collect();
        let out = group(input.clone(), all);
        for (i, a) in out.iter().enumerate() {
            assert!(out[i + 1..].iter().all(|b| !a.intersects(b)));
        }
        assert!(input.iter().all(|r| out.iter().any(|o| r.is_within(o))));
    }

    #[test]
    fn an_insertion_does_not_damage_what_follows() {
        assert_eq!(changed(&[1, 2, 3, 4], &[1, 9, 2, 3, 4], |a, b| a == b), (&[][..], &[9][..]));
        assert_eq!(changed(&[1, 1, 1], &[1, 1], |a, b| a == b), (&[1][..], &[][..]));
        assert_eq!(changed(&[1, 2], &[3, 2], |a, b| a == b), (&[1, 2][..], &[3, 2][..]));
    }

    #[test]
    fn blits_match_tiny_skia_and_respect_the_clip() {
        let mut source = tiny_skia::Pixmap::new(16, 16).unwrap();
        for (i, p) in source.pixels_mut().iter_mut().enumerate() {
            *p = tiny_skia::ColorU8::from_rgba((i * 3) as u8, (i * 7) as u8, (i * 11) as u8, i as u8).premultiply();
        }
        let mut ours = tiny_skia::Pixmap::new(40, 40).unwrap();
        ours.fill(tiny_skia::Color::from_rgba8(30, 90, 200, 255));
        let (before, mut theirs) = (ours.clone(), ours.clone());
        let clip = Clip { x0: 5, y0: 0, x1: 14, y1: 12 };
        blit(&mut ours.as_mut(), -2, 3, source.as_ref(), false, clip);
        theirs.draw_pixmap(-2, 3, source.as_ref(), &tiny_skia::PixmapPaint::default(), tiny_skia::Transform::identity(), None);
        for y in 0..40 {
            for x in 0..40 {
                let i = (y * 40 + x) as usize * 4;
                let inside = x >= clip.x0 && x < clip.x1 && y < clip.y1;
                let want = if inside { &theirs } else { &before };
                for c in 0..4 {
                    assert!(ours.data()[i + c].abs_diff(want.data()[i + c]) <= 1, "{x},{y}");
                }
            }
        }
    }

    #[test]
    fn rectangles_cover_fractional_edges_and_never_panic() {
        let mut pixels = tiny_skia::Pixmap::new(30, 30).unwrap();
        let clip = Clip { x0: 0, y0: 0, x1: 30, y1: 30 };
        let white = tiny_skia::Color::WHITE;
        fill(&mut pixels.as_mut(), rect(2.5, 3.0, 4.0, 2.5), white, clip);
        let alpha = |p: &tiny_skia::Pixmap, x, y| p.pixel(x, y).unwrap().alpha();
        assert_eq!([1, 2, 3, 6, 7].map(|x| alpha(&pixels, x, 3)), [0, 128, 255, 128, 0]);
        assert_eq!([2, 3, 5, 6].map(|y| alpha(&pixels, 4, y)), [0, 255, 128, 0]);
        for i in 0..4000 {
            let f = i as f32;
            let area = rect(f * 0.137 % 40.0 - 5.0, f * 0.291 % 40.0 - 5.0, f * 0.013 % 3.0, f * 0.017 % 3.0);
            fill(&mut pixels.as_mut(), area, white, Clip::new(rect(f % 9.0, f % 7.0, f % 31.0, f % 29.0), 30, 30));
        }
    }

    #[test]
    fn masks_hold_exactly_the_last_clip() {
        let mut mask = tiny_skia::Mask::new(20, 20).unwrap();
        let mut current = None;
        for r in [rect(1.0, 1.0, 10.0, 10.0), rect(5.0, 6.0, 40.0, 3.0), rect(30.0, 0.0, 5.0, 5.0), rect(0.0, 0.0, 2.0, 2.0)] {
            set_mask(&mut mask, &mut current, r);
            let clip = Clip::new(r, 20, 20);
            for (i, v) in mask.data().iter().enumerate() {
                let (x, y) = (i as i32 % 20, i as i32 / 20);
                assert_eq!(*v == 255, x >= clip.x0 && x < clip.x1 && y >= clip.y0 && y < clip.y1);
            }
        }
    }
}
