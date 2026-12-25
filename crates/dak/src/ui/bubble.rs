//! Two widgets iced has no equivalent for: a message that keeps its time and
//! buttons in place, and a line of text that ends in "…" when it is too long.
use super::{Element, Message};
use iced::advanced::text::{self, Paragraph as _, Renderer as _};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, mouse, renderer};
use iced::{Border, Color, Event, Font, Length, Pixels, Point, Rectangle, Renderer, Size, Theme, border};
use std::borrow::Cow;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

/// How a piece of a message shares its last line with the time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece {
    /// The time goes on a line of its own below.
    Block,
    /// Like `Block`, and as wide as the bubble.
    Wide,
    /// A `text` widget: the time follows its last line when there is room.
    Text,
    /// The time follows when there is room beside it.
    Flow,
}

const PAD_X: f32 = 9.0;
const PAD_TOP: f32 = 6.0;
const PAD_BOTTOM: f32 = 7.0;
const GAP: f32 = 4.0;
/// Between the last word and the time.
const FOOT_GAP: f32 = 10.0;
/// The time hangs slightly below the line it follows.
const FOOT_DROP: f32 = 3.0;
const REACT: f32 = 28.0;
/// Room kept beside a bubble for the reaction button.
pub const LANE: f32 = REACT + 12.0;

/// One message: a bubble that always contains its pieces and its time, the
/// reaction button beside it (shown over the whole row) and the menu button in
/// its corner (shown over the bubble).
pub struct Bubble<'a> {
    kinds: Vec<Piece>,
    /// The pieces, then the time, then the two buttons.
    children: Vec<Element<'a>>,
    out: bool,
    max: f32,
    fill: Color,
    radius: border::Radius,
    /// Sent by a right-click; `None` also hides both buttons.
    menu: Option<Message>,
    /// Sent by a double-click beside the bubble.
    reply: Option<Message>,
    /// Keeps the buttons visible, while this message's menu is open.
    held: bool,
}

#[derive(Default, Clone, Copy, PartialEq)]
struct Over {
    row: bool,
    bubble: bool,
}

#[derive(Default)]
struct State {
    over: Over,
    click: Option<mouse::Click>,
}

impl<'a> Bubble<'a> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(pieces: Vec<(Piece, Element<'a>)>, foot: Element<'a>, react: Element<'a>, more: Element<'a>, out: bool, max: f32, fill: Color, radius: border::Radius, menu: Option<Message>, reply: Option<Message>, held: bool) -> Self {
        let (kinds, mut children): (Vec<_>, Vec<_>) = pieces.into_iter().unzip();
        children.extend([foot, react, more]);
        Self { kinds, children, out, max, fill, radius, menu, reply, held }
    }

    /// The bubble itself is the last node.
    fn body(&self, layout: Layout<'_>) -> Rectangle {
        layout.children().last().map_or(layout.bounds(), |l| l.bounds())
    }

    fn over(&self, layout: Layout<'_>, cursor: mouse::Cursor) -> Over {
        let on = self.menu.is_some();
        Over { row: on && cursor.is_over(layout.bounds()), bubble: on && cursor.is_over(self.body(layout)) }
    }
}

/// Width of a paragraph's last line, or `None` when it is read right to left
/// and so ends where the time would be.
fn last_line(paragraph: &Paragraph) -> Option<f32> {
    paragraph.buffer().layout_runs().last().map_or(Some(0.0), |run| (!run.rtl).then_some(run.line_w))
}

impl Widget<Message, Theme, Renderer> for Bubble<'_> {
    fn size(&self) -> Size<Length> { Size::new(Length::Fill, Length::Shrink) }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<State>() }
    fn state(&self) -> tree::State { tree::State::new(State::default()) }
    fn children(&self) -> Vec<Tree> { self.children.iter().map(Tree::new).collect() }
    fn diff(&self, tree: &mut Tree) { tree.diff_children(&self.children) }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let full = limits.max().width;
        let most = (self.max.min(full - LANE) - PAD_X * 2.0).max(40.0);
        let loose = layout::Limits::new(Size::ZERO, Size::new(most, f32::INFINITY));
        let count = self.kinds.len();
        let mut nodes: Vec<layout::Node> = self.children.iter_mut().zip(&mut tree.children).map(|(c, t)| c.as_widget_mut().layout(t, renderer, &loose)).collect();
        let foot = nodes[count].size();

        // Where the last piece ends decides whether the time fits beside it.
        let end = match self.kinds.last() {
            Some(Piece::Text) => last_line(tree.children[count - 1].state.downcast_ref::<iced::advanced::widget::text::State<Paragraph>>().raw()),
            Some(Piece::Flow) => Some(nodes[count - 1].size().width),
            _ => None,
        };
        let beside = end.map(|w| (w + FOOT_GAP + foot.width).ceil()).filter(|w| *w <= most);
        let width = nodes[..=count].iter().map(|n| n.size().width).fold(beside.unwrap_or(0.0), f32::max).min(most).ceil();
        for i in 0..count {
            if self.kinds[i] == Piece::Wide {
                let exact = layout::Limits::new(Size::new(width, 0.0), Size::new(width, f32::INFINITY));
                nodes[i] = self.children[i].as_widget_mut().layout(&mut tree.children[i], renderer, &exact);
            }
        }

        let mut y = PAD_TOP;
        let mut places = Vec::with_capacity(count + 1);
        for (i, n) in nodes[..count].iter().enumerate() {
            if i > 0 { y += GAP }
            places.push(Point::new(PAD_X, y));
            y += n.size().height;
        }
        y += if beside.is_some() { FOOT_DROP } else { foot.height + if count > 0 { 2.0 } else { 0.0 } };
        places.push(Point::new(PAD_X + width - foot.width, y - foot.height));
        let body = Size::new(width + PAD_X * 2.0, y + PAD_BOTTOM - if beside.is_some() { FOOT_DROP } else { 0.0 });
        let x = if self.out { full - body.width } else { 0.0 };

        let more = nodes[count + 2].size().width;
        places.push(Point::new(if self.out { -REACT - 6.0 } else { body.width + 6.0 }, ((body.height - REACT) / 2.0).max(0.0)));
        places.push(Point::new(body.width - more - 3.0, 3.0));
        let mut placed: Vec<_> = nodes.into_iter().zip(places).map(|(n, at)| n.move_to(Point::new(x + at.x, at.y))).collect();
        placed.push(layout::Node::new(body).move_to(Point::new(x, 0.0)));
        layout::Node::with_children(Size::new(full, body.height), placed)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn Operation) {
        operation.traverse(&mut |operation| {
            let pieces = self.kinds.len() + 1;
            for ((c, t), l) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()).take(pieces) {
                c.as_widget_mut().operate(t, l, renderer, operation);
            }
        });
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        let now = self.over(layout, cursor);
        let was = &mut tree.state.downcast_mut::<State>().over;
        let near = *was != Over::default() || now != Over::default() || self.held;
        if *was != now {
            *was = now;
            shell.request_redraw();
        }
        let pieces = self.kinds.len() + 1;
        let layouts: Vec<_> = layout.children().collect();
        if near {
            // The corner button lies over the pieces, so it goes first.
            for (i, shown) in [(pieces + 1, now.bubble || self.held), (pieces, now.row || self.held)] {
                let cursor = if shown { cursor } else { mouse::Cursor::Unavailable };
                self.children[i].as_widget_mut().update(&mut tree.children[i], event, layouts[i], cursor, renderer, clipboard, shell, viewport);
            }
            if shell.is_event_captured() {
                return;
            }
        }
        for i in 0..pieces {
            self.children[i].as_widget_mut().update(&mut tree.children[i], event, layouts[i], cursor, renderer, clipboard, shell, viewport);
        }
        if let (Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)), true, Some(menu)) = (event, now.bubble, &self.menu) {
            shell.publish(menu.clone());
            shell.capture_event();
        }
        if let (Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), Some(reply), Some(at)) = (event, &self.reply, cursor.position()) {
            let last = &mut tree.state.downcast_mut::<State>().click;
            if now.row && !now.bubble && !shell.is_event_captured() {
                let click = mouse::Click::new(at, mouse::Button::Left, *last);
                *last = Some(click);
                if click.kind() == mouse::click::Kind::Double {
                    shell.publish(reply.clone());
                    shell.capture_event();
                }
            } else {
                *last = None;
            }
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        if !cursor.is_over(layout.bounds()) {
            return mouse::Interaction::None;
        }
        self.children.iter().zip(&tree.children).zip(layout.children()).map(|((c, t), l)| c.as_widget().mouse_interaction(t, l, cursor, viewport, renderer)).max().unwrap_or_default()
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        if !layout.bounds().intersects(viewport) {
            return;
        }
        let body = self.body(layout);
        renderer.fill_quad(renderer::Quad { bounds: body, border: Border { radius: self.radius, ..Border::default() }, ..renderer::Quad::default() }, self.fill);
        let layouts: Vec<_> = layout.children().collect();
        let one = |renderer: &mut Renderer, i: usize| self.children[i].as_widget().draw(&tree.children[i], renderer, theme, style, layouts[i], cursor, viewport);
        let pieces = self.kinds.len() + 1;
        for i in 0..pieces {
            one(renderer, i);
        }
        let over = self.over(layout, cursor);
        if over.row || self.held {
            one(renderer, pieces);
        }
        if over.bubble || self.held {
            // A layer of its own: within one layer, text is drawn over fills.
            if let Some(area) = layouts[pieces + 1].bounds().intersection(viewport) {
                renderer.with_layer(area, |renderer| one(renderer, pieces + 1));
            }
        }
    }
}

impl<'a> From<Bubble<'a>> for Element<'a> {
    fn from(b: Bubble<'a>) -> Self { Element::new(b) }
}

/// One line of text, as wide as it is allowed to be, ending in "…" if cut.
pub struct Line<'a> {
    text: Cow<'a, str>,
    size: f32,
    height: f32,
    font: Font,
    color: Color,
}

pub fn line<'a>(text: impl Into<Cow<'a, str>>, size: f32, height: f32, font: Font, color: Color) -> Element<'a> {
    Element::new(Line { text: text.into(), size, height, font, color })
}

#[derive(Default)]
struct Shaped {
    text: String,
    /// The widths for which `paragraph` is right.
    fits: Option<(f32, f32)>,
    size: f32,
    font: Option<Font>,
    paragraph: Paragraph,
}

impl Line<'_> {
    fn shape(&self, content: &str) -> Paragraph {
        Paragraph::with_text(text::Text {
            content,
            bounds: Size::new(f32::INFINITY, self.height),
            size: Pixels(self.size),
            line_height: text::LineHeight::Absolute(Pixels(self.height)),
            font: self.font,
            align_x: text::Alignment::Default,
            align_y: iced::alignment::Vertical::Top,
            shaping: text::Shaping::default(),
            wrapping: text::Wrapping::None,
        })
    }
}

impl Widget<Message, Theme, Renderer> for Line<'_> {
    fn size(&self) -> Size<Length> { Size::new(Length::Fill, Length::Shrink) }
    fn tag(&self) -> tree::Tag { tree::Tag::of::<Shaped>() }
    fn state(&self) -> tree::State { tree::State::new(Shaped::default()) }

    fn layout(&mut self, tree: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        let width = limits.max().width;
        let s = tree.state.downcast_mut::<Shaped>();
        let same = s.text == self.text && s.size == self.size && s.font == Some(self.font);
        if !same || !s.fits.is_some_and(|(from, to)| from <= width && width <= to) {
            let whole = self.shape(&self.text);
            let needs = whole.min_width();
            if needs <= width {
                s.paragraph = whole;
                s.fits = Some((needs, f32::INFINITY));
            } else {
                let room = (width - self.shape("…").min_width()).max(0.0);
                let mut end = match whole.hit_test(Point::new(room, self.height / 2.0)) {
                    Some(text::Hit::CharOffset(at)) => at.min(self.text.len()),
                    None => 0,
                };
                // Right-to-left text starts at the far edge; find its cut from the end.
                if end == 0 { end = self.text.len() }
                // The hit may round up to the letter that does not fit.
                loop {
                    while !self.text.is_char_boundary(end) { end -= 1 }
                    s.paragraph = self.shape(&format!("{}…", self.text[..end].trim_end()));
                    if end == 0 || s.paragraph.min_width() <= width { break }
                    end -= 1;
                }
                s.fits = Some((width, width));
            }
            s.text = self.text.clone().into_owned();
            s.size = self.size;
            s.font = Some(self.font);
        }
        layout::Node::new(Size::new(width, self.height))
    }

    fn operate(&mut self, _: &mut Tree, layout: Layout<'_>, _: &Renderer, operation: &mut dyn Operation) {
        operation.text(None, layout.bounds(), &self.text);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, _: &Theme, _: &renderer::Style, layout: Layout<'_>, _: mouse::Cursor, viewport: &Rectangle) {
        renderer.fill_paragraph(&tree.state.downcast_ref::<Shaped>().paragraph, layout.position(), self.color, *viewport);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::widget::{Space, text as label};

    /// Lays out one message and returns the bubble, its pieces and its time.
    fn lay(text: &str, foot: f32, out: bool, full: f32) -> (Rectangle, Vec<Rectangle>, Rectangle) {
        for f in [&include_bytes!("../../assets/fonts/Roboto-Regular.ttf")[..]] {
            iced::advanced::graphics::text::font_system().write().unwrap().load_font(Cow::Borrowed(f));
        }
        let button = || Element::from(Space::new().width(24.0).height(24.0));
        let words = label(text.to_owned()).size(15.0).line_height(Pixels(20.0)).wrapping(text::Wrapping::WordOrGlyph);
        let mut b: Element = Bubble::new(vec![(Piece::Text, words.into())], Space::new().width(foot).height(16.0).into(), button(), button(), out, 400.0, Color::BLACK, 12.0.into(), Some(Message::Unreply), None, false).into();
        let renderer = Renderer::new(Font::with_name("Roboto"), Pixels(16.0));
        let mut tree = Tree::new(&b);
        let node = b.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(full, f32::INFINITY)));
        let all: Vec<Rectangle> = node.children().iter().map(layout::Node::bounds).collect();
        (all[4], vec![all[0]], all[1])
    }

    fn inside(outer: Rectangle, inner: Rectangle) -> bool {
        inner.x >= outer.x && inner.y >= outer.y && inner.x + inner.width <= outer.x + outer.width + 0.5 && inner.y + inner.height <= outer.y + outer.height + 0.5
    }

    #[test]
    fn everything_stays_inside_the_bubble() {
        let long = "A".repeat(300);
        let words = "several ordinary words ".repeat(12);
        for text in ["", "k", "Hai", "Bring a jacket", words.trim(), &long, "नमस्ते दुनिया 🎄", "שלום עולם"] {
            for foot in [44.0, 90.0, 180.0] {
                for (out, full) in [(false, 800.0), (true, 800.0), (true, 260.0)] {
                    let (body, pieces, time) = lay(text, foot, out, full);
                    assert!(pieces.iter().all(|p| inside(body, *p)), "{text:?} {foot} {full}: {pieces:?} outside {body:?}");
                    assert!(inside(body, time), "{text:?} {foot} {full}: {time:?} outside {body:?}");
                    assert!(body.x >= -0.5 && body.x + body.width <= full + 0.5);
                }
            }
        }
    }

    #[test]
    fn the_time_shares_the_last_line_only_when_it_fits() {
        let (short, pieces, time) = lay("Hai", 50.0, false, 800.0);
        assert!(time.x >= pieces[0].x + pieces[0].width && short.height < 36.0, "{short:?}");
        // Fills the line, so the time needs one of its own.
        let (_, pieces, time) = lay("several ordinary words that nearly fill the whole line", 90.0, false, 800.0);
        assert!(time.y >= pieces[0].y + pieces[0].height, "{time:?} {pieces:?}");
    }

    #[test]
    fn a_long_line_ends_in_an_ellipsis_within_its_width() {
        let renderer = Renderer::new(Font::with_name("Roboto"), Pixels(16.0));
        for text in ["Businnect WhatsApp User Group 1", "हिंदी में एक लंबा नाम जो नहीं समाता", "🎄🎄🎄🎄🎄🎄🎄🎄🎄🎄🎄🎄"] {
            let mut l = line(text, 16.0, 22.0, Font::with_name("Roboto"), Color::WHITE);
            let mut tree = Tree::new(&l);
            for width in [90.0, 140.0, 2000.0, 120.0] {
                let _ = l.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(width, 40.0)));
                assert!(tree.state.downcast_ref::<Shaped>().paragraph.min_width() <= width, "{text} {width}");
            }
        }
    }
}
