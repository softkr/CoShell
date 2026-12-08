//! A picker that takes only the room of the choice it shows.
//!
//! iced's pick list is as wide as its longest option, so a short choice leaves a hole after it
//! and the things in a row end up unevenly apart. Here the list keeps that width (its menu
//! needs it) but hangs over to the right, unseen: the row is given the width of the choice
//! drawn over it, and only that part answers the pointer.

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use iced::{Background, Border, Color, Element, Event, Length, Rectangle, Size, Theme, Vector};

type Renderer = iced::Renderer;

pub struct Tight<'a, Message> {
    picker: Element<'a, Message, Theme, Renderer>,
    face: Element<'a, Message, Theme, Renderer>,
    /// The ground under the pointer, and its corner.
    lit: Color,
    radius: f32,
    /// How far the face's padding reaches past the room taken on each side, so the row
    /// spaces the words and not the ground round them.
    bleed: f32,
}

impl<'a, Message> Tight<'a, Message> {
    /// `picker` draws nothing itself; `face` is the choice, with the picker's own padding.
    pub fn new(picker: impl Into<Element<'a, Message, Theme, Renderer>>, face: impl Into<Element<'a, Message, Theme, Renderer>>, lit: Color, radius: f32, bleed: f32) -> Self {
        Self { picker: picker.into(), face: face.into(), lit, radius, bleed }
    }
}

/// The pointer, as far as the picker may know: only while it is over the face.
fn over(cursor: mouse::Cursor, face: Rectangle) -> mouse::Cursor {
    if cursor.is_over(face) { cursor } else { mouse::Cursor::Unavailable }
}

/// The picker's and the face's place.
fn parts(layout: Layout<'_>) -> (Layout<'_>, Layout<'_>) {
    let mut c = layout.children();
    (c.next().expect("picker layout"), c.next().expect("face layout"))
}

impl<Message> Widget<Message, Theme, Renderer> for Tight<'_, Message> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.picker), Tree::new(&self.face)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.picker, &self.face]);
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        let face = self.face.as_widget_mut().layout(&mut tree.children[1], renderer, &limits.loose());
        let picker = self.picker.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, Size::new(f32::INFINITY, face.size().height)));
        let out = iced::Point::new(-self.bleed, 0.0);
        let size = Size::new((face.size().width - 2.0 * self.bleed).max(0.0), face.size().height);
        layout::Node::with_children(size, vec![picker.move_to(out), face.move_to(out)])
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (picker, face) = parts(layout);
        self.picker.as_widget_mut().update(&mut tree.children[0], event, picker, over(cursor, face.bounds()), renderer, clipboard, shell, viewport);
    }

    fn draw(&self, tree: &Tree, renderer: &mut Renderer, theme: &Theme, style: &renderer::Style, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle) {
        use iced::advanced::Renderer as _;
        let (_, face) = parts(layout);
        if cursor.is_over(face.bounds()) {
            renderer.fill_quad(renderer::Quad { bounds: face.bounds(), border: Border { radius: self.radius.into(), ..Default::default() }, ..Default::default() }, Background::Color(self.lit));
        }
        self.face.as_widget().draw(&tree.children[1], renderer, theme, style, face, cursor, viewport);
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &Renderer) -> mouse::Interaction {
        let (picker, face) = parts(layout);
        self.picker.as_widget().mouse_interaction(&tree.children[0], picker, over(cursor, face.bounds()), viewport, renderer)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &Renderer, operation: &mut dyn widget::Operation) {
        let (picker, _) = parts(layout);
        self.picker.as_widget_mut().operate(&mut tree.children[0], picker, renderer, operation);
    }

    fn overlay<'b>(&'b mut self, tree: &'b mut Tree, layout: Layout<'b>, renderer: &Renderer, viewport: &Rectangle, translation: Vector) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let (picker, _) = parts(layout);
        self.picker.as_widget_mut().overlay(&mut tree.children[0], picker, renderer, viewport, translation)
    }
}

impl<'a, Message: 'a> From<Tight<'a, Message>> for Element<'a, Message, Theme, Renderer> {
    fn from(t: Tight<'a, Message>) -> Self {
        Element::new(t)
    }
}
