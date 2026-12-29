//! How a menu opens: as WhatsApp's do, it grows a little past its size and
//! settles while it drops into place, and the reactions over a message pop
//! out of the middle of their bottom edge. Only what is painted moves; the
//! rows take clicks where they end up from the first frame.

use std::collections::HashMap;

use egui::emath::TSTransform;
use egui::{Context, Id, LayerId, Order, Pos2, Rect, vec2};

/// How long a menu takes to open, in seconds.
const OPEN: f64 = 0.3;

/// When each floating layer came up, and whether it opens as a menu does.
#[derive(Clone, Default)]
struct Seen(HashMap<LayerId, (f64, bool)>);

fn seen_id() -> Id {
    Id::unique("menus-opening")
}

/// Holds menus at a moment of their opening, for tests, which otherwise see
/// them open.
pub(crate) fn still_id() -> Id {
    Id::unique("menus-opening-still")
}

/// Moves the menus that are opening. Called once everything is drawn.
pub fn animate(ctx: &Context) {
    let still = ctx.data(|data| data.get_temp::<f64>(still_id()));
    if (cfg!(test) && still.is_none()) || ctx.global_style().animation_time <= 0.0 {
        return;
    }
    let now = ctx.input(|input| input.time);
    let menu_open = egui::Popup::is_any_open(ctx);
    let mut before = ctx
        .data_mut(|data| data.remove_temp::<Seen>(seen_id()))
        .unwrap_or_default();
    let layers = ctx.memory(|memory| memory.areas().visible_layer_ids());
    let mut seen = Seen::default();
    let mut moving = false;
    for layer in layers {
        if layer.order != Order::Foreground {
            continue;
        }
        let (since, menu) = before
            .0
            .remove(&layer)
            .unwrap_or_else(|| (now, menu_open || super::picker::is_area(layer.id)));
        seen.0.insert(layer, (since, menu));
        let at = still.unwrap_or(now - since);
        if !menu || at >= OPEN {
            continue;
        }
        moving = true;
        if let Some(rect) = ctx.memory(|memory| memory.area_rect(layer.id)) {
            let (scale, drop) = grown(at);
            let mut transform = about(rect.center(), scale);
            transform.translation += vec2(0.0, drop);
            ctx.transform_layer_shapes_after_rounding(layer, transform);
        }
    }
    ctx.data_mut(|data| data.insert_temp(seen_id(), seen));
    if moving && still.is_none() {
        ctx.request_repaint();
    }
}

/// How far a menu's reactions have popped out, from 0 to 1, for the layer
/// they are drawn on. The layer is known from its second frame.
fn popped(ctx: &Context, layer: LayerId) -> f32 {
    let at = match ctx.data(|data| data.get_temp::<f64>(still_id())) {
        Some(at) => at,
        None if cfg!(test) => return 1.0,
        None => {
            let since = ctx.data(|data| {
                data.get_temp::<Seen>(seen_id())
                    .and_then(|seen| seen.0.get(&layer).map(|(since, _)| *since))
            });
            since.map_or(0.0, |since| ctx.input(|input| input.time) - since)
        }
    };
    bezier(0.1, 0.82, 0.25, 1.0, (at / OPEN) as f32)
}

/// Draws the reactions `add` adds, popping out while their menu opens.
pub fn pop(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> Rect) {
    let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
    let start = ctx.graphics_mut(|graphics| graphics.entry(layer).next_idx());
    let rect = add(ui);
    let scale = popped(&ctx, layer);
    if scale < 1.0 {
        ctx.graphics_mut(|graphics| {
            let list = graphics.entry(layer);
            let end = list.next_idx();
            // Never quite nothing, which would leave text with no size.
            let transform = about(rect.center_bottom(), scale.max(0.01));
            list.transform_after_rounding_range(start, end, transform);
        });
    }
}

/// Draws the panel or page `add` adds, which glides in from the end of the
/// row over `far` points when it comes up and when `view`, what it shows,
/// changes.
pub fn slide<R>(
    ui: &mut egui::Ui,
    id: &str,
    view: impl std::hash::Hash + std::fmt::Debug,
    far: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let (ctx, layer) = (ui.ctx().clone(), ui.layer_id());
    let still = ctx.data(|data| data.get_temp::<f64>(still_id()));
    if (cfg!(test) && still.is_none()) || ctx.global_style().animation_time <= 0.0 {
        return add(ui);
    }
    let (now, frame) = (ctx.input(|input| input.time), ctx.cumulative_frame_nr());
    let (id, view) = (Id::unique("slide").with(id), Id::unique("view").with(view));
    // What it showed, since when, and the last frame it was drawn in: one
    // that was away for a frame comes up anew.
    let since = ctx.data_mut(|data| {
        let since = match data.get_temp::<(Id, f64, u64)>(id) {
            Some((shown, since, last)) if shown == view && last + 1 >= frame => since,
            _ => now,
        };
        data.insert_temp(id, (view, since, frame));
        since
    });
    let start = ctx.graphics_mut(|graphics| graphics.entry(layer).next_idx());
    let shown = add(ui);
    let at = still.unwrap_or(now - since);
    if at < OPEN {
        let away = far * (1.0 - bezier(0.1, 0.82, 0.25, 1.0, (at / OPEN) as f32));
        let end = if super::mirror::rtl(&ctx) { -1.0 } else { 1.0 };
        ctx.graphics_mut(|graphics| {
            let list = graphics.entry(layer);
            let to = list.next_idx();
            let transform = TSTransform::from_translation(vec2(end * away, 0.0));
            list.transform_after_rounding_range(start, to, transform);
        });
        if still.is_none() {
            ctx.request_repaint();
        }
    }
    shown
}

/// Scales by `scale` with `pivot` staying where it is.
fn about(pivot: Pos2, scale: f32) -> TSTransform {
    TSTransform::new(pivot.to_vec2() * (1.0 - scale), scale)
}

/// A menu's size and how far it is from its place, `at` seconds after it
/// opened. Each half of the movement follows the curve by itself, as CSS
/// keyframes do.
fn grown(at: f64) -> (f32, f32) {
    let t = (at / OPEN).clamp(0.0, 1.0) as f32;
    let ease = |t: f32| bezier(0.17, 0.17, 0.0, 1.0, t);
    if t < 0.5 {
        let k = ease(t * 2.0);
        (egui::lerp(0.95..=1.01, k), egui::lerp(-8.0..=0.0, k))
    } else {
        (egui::lerp(1.01..=1.0, ease(t * 2.0 - 1.0)), 0.0)
    }
}

/// CSS's `cubic-bezier`.
fn bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let at = |a: f32, b: f32, u: f32| {
        3.0 * (1.0 - u) * (1.0 - u) * u * a + 3.0 * (1.0 - u) * u * u * b + u * u * u
    };
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..16 {
        let mid = f32::midpoint(low, high);
        if at(x1, x2, mid) < t {
            low = mid;
        } else {
            high = mid;
        }
    }
    at(y1, y2, low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_grows_past_its_size_and_settles() {
        assert_eq!(grown(0.0), (0.95, -8.0));
        let (scale, drop) = grown(OPEN / 2.0);
        assert!((scale - 1.01).abs() < 1e-3 && drop.abs() < 1e-3);
        assert_eq!(grown(OPEN), (1.0, 0.0));
        let pivot = egui::pos2(40.0, 90.0);
        assert!((about(pivot, 0.5) * pivot - pivot).length() < 1e-4);
    }
}
