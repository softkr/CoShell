//! Small motions for the side panel: rows that slide in one after another, a card that lifts
//! under the pointer, and a group that folds open or shut.

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::{Element, Event, Length, Rectangle, Renderer, Size, Theme, Transformation, Vector, mouse};


/// A folder's rows: each starts this long after the one above (up to `SLIDE_ROWS` rows,
/// the rest come with the last), takes `SLIDE` (s), from `SLIDE_PX` to one side.
pub const SLIDE_STEP: f32 = 0.018;
pub const SLIDE: f32 = 0.26;
pub const SLIDE_ROWS: usize = 14;
pub const SLIDE_PX: f32 = 28.0;

/// How far row `index` still has to go, `elapsed` seconds after its folder opened: 1 → 0.
pub fn slide(elapsed: f32, index: usize) -> f32 {
    let t = ((elapsed - SLIDE_STEP * index.min(SLIDE_ROWS) as f32) / SLIDE).clamp(0.0, 1.0);
    (1.0 - t).powi(3)
}

/// How long a folder's entrance lasts (s).
pub const SLIDE_LEN: f32 = SLIDE_STEP * SLIDE_ROWS as f32 + SLIDE;

/// Draws its content smaller (around its centre) and moved, or not at all; its place in the
/// layout, and what it does with input, stay as they are.
pub struct Shift<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    scale: f32,
    offset: Vector,
    shown: bool,
}

impl<'a, Message> Shift<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>, scale: f32, offset: Vector, shown: bool) -> Self {
        Self { content: content.into(), scale, offset, shown }
    }
}

impl<Message> Widget<Message, Theme, Renderer> for Shift<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        use iced::advanced::Renderer as _;
        if !self.shown {
            return;
        }
        if self.scale == 1.0 && self.offset == Vector::ZERO {
            return self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        }
        let c = layout.bounds().center();
        let place = Transformation::translate(c.x + self.offset.x, c.y + self.offset.y) * Transformation::scale(self.scale) * Transformation::translate(-c.x, -c.y);
        renderer.with_transformation(place, |r| self.content.as_widget().draw(&tree.children[0], r, theme, style, layout, cursor, viewport));
    }

    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn widget::Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }
    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<iced::advanced::overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Shift<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(s: Shift<'a, Message>) -> Self {
        Element::new(s)
    }
}

/// Seconds since the app started: the clock of motions that never stop (a connected server's
/// pulse). Pure in tests: always the same moment.
pub fn seconds() -> f32 {
    #[cfg(test)]
    return 0.0;
    #[cfg(not(test))]
    {
        static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
        START.elapsed().as_secs_f32()
    }
}

/// How long a group takes to fold open or shut (s).
#[cfg_attr(test, allow(dead_code))]
pub const FOLD: f32 = 0.24;

/// Shows `open` (0 → 1) of its content's height, cut off below: a group folding open or shut.
pub struct Fold<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    open: f32,
}

impl<'a, Message> Fold<'a, Message> {
    pub fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>, open: f32) -> Self {
        Self { content: content.into(), open: open.clamp(0.0, 1.0) }
    }
}

impl<Message> Widget<Message, Theme, Renderer> for Fold<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let content = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &limits.height(Length::Shrink));
        let size = content.size();
        layout::Node::with_children(Size::new(size.width, size.height * self.open), vec![content])
    }
    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        use iced::advanced::Renderer as _;
        let Some(visible) = layout.bounds().intersection(viewport) else { return };
        let content = layout.children().next().expect("the content");
        renderer.with_layer(visible, |r| self.content.as_widget().draw(&tree.children[0], r, theme, style, content, cursor, &visible));
    }
    fn update(&mut self, tree: &mut Tree, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, renderer: &Renderer, clipboard: &mut dyn Clipboard, shell: &mut Shell<'_, Message>, viewport: &Rectangle) {
        // Half folded, nothing in it is offered: it is on its way in or out.
        if self.open >= 1.0 {
            let content = layout.children().next().expect("the content");
            self.content.as_widget_mut().update(&mut tree.children[0], event, content, cursor, renderer, clipboard, shell, viewport);
        }
    }
    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        let content = layout.children().next().expect("the content");
        self.content.as_widget().mouse_interaction(&tree.children[0], content, cursor, viewport, renderer)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn widget::Operation) {
        let content = layout.children().next().expect("the content");
        self.content.as_widget_mut().operate(&mut tree.children[0], content, renderer, operation);
    }
}

impl<'a, Message: 'a> From<Fold<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(f: Fold<'a, Message>) -> Self {
        Element::new(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_slide_in_one_after_another() {
        assert_eq!(slide(0.0, 0), 1.0, "all the way out at first");
        assert!(slide(0.1, 0) < slide(0.1, 3), "the first row is ahead");
        assert_eq!(slide(SLIDE_LEN, 100), 0.0, "even a long folder is in place when it is over");
        assert_eq!(slide(SLIDE_LEN, 100), slide(SLIDE_LEN, SLIDE_ROWS), "rows past the first few come together");
    }
}
