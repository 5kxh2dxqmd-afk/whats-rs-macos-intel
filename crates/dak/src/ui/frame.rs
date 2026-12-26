//! whats-rs's own title bar, and the edges that resize a window without the
//! system's frame. Elsewhere than on Windows the system draws both.
use super::widgets::{Icon, brand, draw, icon};
use super::{Chrome, Element, Message, theme::Palette};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::widget::{button, column, container, row, space};
use iced::{Border, Center, Color, Event, Fill, Length, Point, Rectangle, Renderer, Size, Theme, Vector, window::{self, Direction}};

pub const BAR_H: f32 = if cfg!(windows) { 32.0 } else { 0.0 };
const EDGE: f32 = 5.0;
const CORNER: f32 = 12.0;

/// `under` is what the bar's stretches continue upwards: their width and colour.
pub fn framed<'a>(p: &'static Palette, maximized: bool, under: Vec<(Length, Color)>, content: Element<'a>) -> Element<'a> {
    if !cfg!(windows) {
        return content;
    }
    let bar = row![
        container(brand(16.0)).center_y(Fill).padding([0, 12]),
        space::horizontal(),
        control(p, &icon::minimize, Chrome::Minimize),
        control(p, if maximized { &icon::restore } else { &icon::maximize }, Chrome::Maximize),
        control(p, &icon::x, Chrome::Close),
    ]
    .align_y(Center)
    .height(BAR_H);
    let under = under.into_iter().map(|(width, color)| super::widgets::boxed(iced::widget::Space::new(), color, 0.0).width(width).height(BAR_H).into());
    let bar = iced::widget::stack![iced::widget::Row::with_children(under).width(Fill).height(BAR_H), bar].width(Fill).height(BAR_H);
    Element::new(Frame { child: column![bar, container(content).width(Fill).height(Fill)].into(), maximized })
}

fn control<'a>(p: &'static Palette, i: &'static Icon, act: Chrome) -> Element<'a> {
    let close = matches!(act, Chrome::Close);
    let size = if close { 18.0 } else { 14.0 };
    button(container(draw(i, size, p.ink)).center(Fill))
        .width(46)
        .height(BAR_H)
        .padding(0)
        .on_press(Message::Window(act))
        .style(move |_, status| {
            let lit = matches!(status, button::Status::Hovered | button::Status::Pressed);
            let ground = if close { Color::from_rgb8(0xc4, 0x2b, 0x1c) } else { p.surface_raised };
            button::Style { background: lit.then_some(ground.into()), text_color: p.ink, border: Border::default(), ..button::Style::default() }
        })
        .into()
}

/// How long the divider's green glow takes to fade in or out.
const GLOW_TIME: f32 = 0.16;
/// Distance from the divider that counts as hovering it.
const GRIP: f32 = 6.0;

/// The edge between the chat list and the chat, `at` pixels from the left.
/// Lies over both; dragging it asks for another width, and a double-click for
/// the usual one. A thin separator is always drawn; hovering makes the whole
/// line below the title bar glow green smoothly.
pub struct Divider {
    pub at: f32,
    pub color: Color,
    pub line: Color,
}

#[derive(Default)]
struct Grip {
    /// Where on the edge it was taken hold of.
    held: Option<f32>,
    hovered: bool,
    lit: bool,
    /// Eased glow from 0 (separator only) to 1 (full green glow).
    glow: f32,
    last: Option<std::time::Instant>,
    click: Option<mouse::Click>,
}

impl Divider {
    fn over(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> Option<Point> {
        cursor.position_in(layout.bounds()).filter(|p| (p.x - self.at).abs() <= GRIP)
    }
}

impl Widget<Message, Theme, Renderer> for Divider {
    fn size(&self) -> Size<Length> { Size::new(Length::Fill, Length::Fill) }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Grip>() }
    fn state(&self) -> tree::State { tree::State::new(Grip::default()) }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node { layout::Node::new(limits.max()) }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, _: &Rectangle) {
        let grip = tree.state.downcast_mut::<Grip>();
        let redo = matches!(event, Event::Window(window::Event::RedrawRequested(_)));
        // Redraw ticks carry no useful hover state; keep what pointer events set.
        if !redo {
            let p = layout.bounds();
            grip.hovered = cursor.position_in(p).is_some_and(|at| (at.x - self.at).abs() <= GRIP);
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) if self.over(layout, cursor).is_some() => {
                let at = self.over(layout, cursor).unwrap();
                let click = mouse::Click::new(at, mouse::Button::Left, grip.click);
                grip.click = Some(click);
                if click.kind() == mouse::click::Kind::Double {
                    shell.publish(Message::ListWidth(super::view::LIST_W));
                    shell.publish(Message::ListWidthDone);
                } else {
                    grip.held = Some(at.x - self.at);
                }
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if let Some(offset) = grip.held => {
                shell.publish(Message::ListWidth((position.x - layout.bounds().x - offset).round()));
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if grip.held.take().is_some() => {
                shell.publish(Message::ListWidthDone);
                shell.capture_event();
            }
            _ => {}
        }
        let want = grip.held.is_some() || grip.hovered;
        if grip.lit != want {
            grip.lit = want;
            grip.last = None;
            shell.request_redraw();
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let target = if grip.lit { 1.0 } else { 0.0 };
            let dt = grip.last.map_or(1.0 / 60.0, |t| now.saturating_duration_since(t).as_secs_f32().clamp(0.0, 0.05));
            grip.last = Some(*now);
            if (grip.glow - target).abs() > 0.0005 {
                let step = dt / GLOW_TIME;
                grip.glow = if grip.glow < target { (grip.glow + step).min(target) } else { (grip.glow - step).max(target) };
                if (grip.glow - target).abs() > 0.0005 {
                    shell.request_redraw();
                }
            }
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, _: &Rectangle, _: &Renderer) -> mouse::Interaction {
        if tree.state.downcast_ref::<Grip>().held.is_some() || self.over(layout, cursor).is_some() { mouse::Interaction::ResizingHorizontally } else { mouse::Interaction::None }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {
        use iced::advanced::Renderer as _;
        let all = layout.bounds();
        let grip = tree.state.downcast_ref::<Grip>();
        // The always-visible hairline between the list and the conversation.
        renderer.fill_quad(renderer::Quad { bounds: Rectangle { x: all.x + self.at - 0.5, y: all.y, width: 1.0, height: all.height }, ..renderer::Quad::default() }, self.line);
        // Ease the intensity so the glow eases in and out instead of popping.
        let t = grip.glow.clamp(0.0, 1.0);
        let g = t * t * (3.0 - 2.0 * t);
        if g > 0.001 {
            // A soft halo, a tighter mid glow and a bright core, spanning the
            // entire line below the title bar.
            let alpha = |a: f32| Color { a: a * g, ..self.color };
            renderer.fill_quad(renderer::Quad { bounds: Rectangle { x: all.x + self.at - 6.0, y: all.y, width: 12.0, height: all.height }, ..renderer::Quad::default() }, alpha(0.07));
            renderer.fill_quad(renderer::Quad { bounds: Rectangle { x: all.x + self.at - 2.5, y: all.y, width: 5.0, height: all.height }, ..renderer::Quad::default() }, alpha(0.16));
            renderer.fill_quad(renderer::Quad { bounds: Rectangle { x: all.x + self.at - 1.0, y: all.y, width: 2.0, height: all.height }, ..renderer::Quad::default() }, alpha(0.95));
        }
    }
}

impl<'a> From<Divider> for Element<'a> {
    fn from(d: Divider) -> Self { Element::new(d) }
}

struct Frame<'a> {
    child: Element<'a>,
    maximized: bool,
}

/// The edge or corner of a window of this size that `at` would resize.
fn edge(at: Point, size: Size) -> Option<Direction> {
    let (left, right) = (at.x < EDGE, at.x >= size.width - EDGE);
    let (top, bottom) = (at.y < EDGE, at.y >= size.height - EDGE);
    if !(left || right || top || bottom) {
        return None;
    }
    // Corners reach along the edges, since a few pixels are hard to hit.
    let (west, east) = (at.x < CORNER, at.x >= size.width - CORNER);
    let (north, south) = (at.y < CORNER, at.y >= size.height - CORNER);
    Some(match (north, south, west, east) {
        (true, _, true, _) => Direction::NorthWest,
        (true, _, _, true) => Direction::NorthEast,
        (_, true, true, _) => Direction::SouthWest,
        (_, true, _, true) => Direction::SouthEast,
        _ if top => Direction::North,
        _ if bottom => Direction::South,
        _ if left => Direction::West,
        _ => Direction::East,
    })
}

impl Frame<'_> {
    fn edge(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> Option<Direction> {
        if self.maximized { None } else { edge(cursor.position_in(layout.bounds())?, layout.bounds().size()) }
    }
}

impl Widget<Message, Theme, Renderer> for Frame<'_> {
    fn size(&self) -> Size<Length> { Size::new(Length::Fill, Length::Fill) }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Option<mouse::Click>>() }
    fn state(&self) -> tree::State { tree::State::new(None::<mouse::Click>) }
    fn children(&self) -> Vec<Tree> { vec![Tree::new(&self.child)] }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(std::slice::from_ref(&self.child)) }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let child = self.child.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(limits.max(), vec![child])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        self.child.as_widget_mut().operate(&mut tree.children[0], layout.children().next().unwrap(), renderer, operation);
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        let press = match event {
            Event::Mouse(mouse::Event::ButtonPressed(button)) => Some(*button),
            _ => None,
        };
        if press == Some(mouse::Button::Left) && let Some(direction) = self.edge(layout, cursor) {
            shell.publish(Message::Window(Chrome::Resize(direction)));
            shell.capture_event();
            return;
        }
        self.child.as_widget_mut().update(&mut tree.children[0], event, layout.children().next().unwrap(), cursor, renderer, clipboard, shell, viewport);
        let Some(at) = cursor.position_in(layout.bounds()).filter(|at| at.y < BAR_H && !shell.is_event_captured()) else { return };
        let act = match press {
            Some(mouse::Button::Left) => {
                let last = tree.state.downcast_mut::<Option<mouse::Click>>();
                let click = mouse::Click::new(at, mouse::Button::Left, *last);
                *last = Some(click);
                if click.kind() == mouse::click::Kind::Double { Chrome::Maximize } else { Chrome::Drag }
            }
            Some(mouse::Button::Right) => Chrome::Menu,
            _ => return,
        };
        shell.publish(Message::Window(act));
        shell.capture_event();
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        match self.edge(layout, cursor) {
            Some(Direction::North | Direction::South) => mouse::Interaction::ResizingVertically,
            Some(Direction::East | Direction::West) => mouse::Interaction::ResizingHorizontally,
            Some(Direction::NorthEast | Direction::SouthWest) => mouse::Interaction::ResizingDiagonallyUp,
            Some(Direction::NorthWest | Direction::SouthEast) => mouse::Interaction::ResizingDiagonallyDown,
            None => self.child.as_widget().mouse_interaction(&tree.children[0], layout.children().next().unwrap(), cursor, viewport, renderer),
        }
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        self.child.as_widget().draw(&tree.children[0], renderer, theme, style, layout.children().next().unwrap(), cursor, viewport);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.child.as_widget_mut().overlay(&mut tree.children[0], layout.children().next().unwrap(), renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_rim_resizes() {
        let at = |x, y| edge(Point::new(x, y), Size::new(800.0, 600.0));
        assert!(at(400.0, 300.0).is_none() && at(400.0, 6.0).is_none() && at(10.0, 10.0).is_none());
        assert!(matches!(at(400.0, 1.0), Some(Direction::North)));
        assert!(matches!(at(799.0, 300.0), Some(Direction::East)));
        assert!(matches!(at(2.0, 9.0), Some(Direction::NorthWest)));
        assert!(matches!(at(790.0, 599.0), Some(Direction::SouthEast)));
    }
}
