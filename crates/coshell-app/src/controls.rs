//! The controls: one set of buttons, fields, menus and marks that every surface is built from.
//!
//! Three heights ([`Size`]), each with its own corner, type size and room at the sides, so
//! things side by side are the same height and one inside another keeps its curve. Every
//! button answers the pointer the same way: it lifts under it, and sinks when pressed.

use std::sync::LazyLock;

use iced::widget::{Button, Column, Container, TextInput, button, container, pick_list, rich_text, row, span, stack, svg, text, text_editor, text_input, tooltip};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Shadow, Theme, Vector};

use crate::app::Message;
use crate::icons::{SEARCH, X, tinted};
use crate::theme::{self, alpha};
use crate::ui::{El, MEDIUM, tip};

type Icon = LazyLock<svg::Handle>;

/// How tall a control is.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Size {
    /// Inside a row or a strip.
    S,
    /// The window's own bars, the side panel, cards.
    M,
    /// Pages and dialogs: beside a field.
    L,
}

impl Size {
    pub(crate) const fn height(self) -> f32 {
        match self {
            Size::S => 24.0,
            Size::M => 28.0,
            Size::L => 32.0,
        }
    }

    pub(crate) const fn radius(self) -> f32 {
        match self {
            Size::S => 6.0,
            Size::M => 7.0,
            Size::L => 8.0,
        }
    }

    const fn side(self) -> f32 {
        match self {
            Size::S => 9.0,
            Size::M => 11.0,
            Size::L => 14.0,
        }
    }

    const fn text(self) -> f32 {
        if matches!(self, Size::S) { theme::FS_S } else { theme::FS_M }
    }

    const fn icon(self) -> f32 {
        if matches!(self, Size::S) { 13.0 } else { 15.0 }
    }
}

/// What pressing a button means here.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Btn {
    /// The one thing this surface is for.
    Primary,
    /// Any other action.
    Plain,
    /// An action that stays out of the way until the pointer comes.
    Ghost,
    /// A way on, in words alone: it lines up with the text around it.
    Link,
    /// Something is lost by it.
    Danger,
}

const LIFT: Shadow = Shadow { color: alpha(Color::BLACK, 0.16), offset: Vector::new(0.0, 1.0), blur_radius: 2.0 };

/// A solid button's fill, a little brighter under the pointer and a little darker pressed.
fn toned(c: Color, status: button::Status) -> Color {
    let to = |target: f32, t: f32| Color { r: c.r + (target - c.r) * t, g: c.g + (target - c.g) * t, b: c.b + (target - c.b) * t, a: c.a };
    match status {
        button::Status::Hovered => to(0.5, 0.12),
        button::Status::Pressed => to(0.5, 0.28),
        _ => c,
    }
}

pub(crate) fn btn_style(kind: Btn, size: Size) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, status| {
        use button::Status::{Disabled, Hovered, Pressed};
        let by = |rest: Color, hover: Color, press: Color| match status {
            Hovered => hover,
            Pressed => press,
            _ => rest,
        };
        let (bg, fg, edge, lift) = match kind {
            Btn::Primary => (toned(theme::accent(), status), theme::on_accent(), Color::TRANSPARENT, true),
            Btn::Danger => (toned(theme::danger(), status), Color::WHITE, Color::TRANSPARENT, true),
            Btn::Plain => (by(theme::raised(), theme::raised_hover(), theme::raised_press()), theme::text(), theme::edge(), true),
            Btn::Ghost => (by(Color::TRANSPARENT, theme::hover(), theme::selected()), by(theme::text_2(), theme::text(), theme::text()), Color::TRANSPARENT, false),
            Btn::Link => (Color::TRANSPARENT, by(theme::text_2(), theme::text(), theme::text_3()), Color::TRANSPARENT, false),
        };
        let off = matches!(status, Disabled);
        let fade = |c: Color, by: f32| if off { alpha(c, c.a * by) } else { c };
        button::Style {
            background: Some(Background::Color(fade(bg, 0.4))),
            text_color: fade(fg, 0.45),
            // A clear edge would still take its width off the fill.
            border: Border { color: fade(edge, 0.6), width: if edge.a > 0.0 { 1.0 } else { 0.0 }, radius: size.radius().into() },
            shadow: if lift && !off && !matches!(status, Pressed) { LIFT } else { Shadow::default() },
            ..Default::default()
        }
    }
}

fn ink(kind: Btn, on: bool) -> Color {
    let c = match kind {
        Btn::Primary => theme::on_accent(),
        Btn::Danger => Color::WHITE,
        Btn::Plain => theme::text(),
        Btn::Ghost | Btn::Link => theme::text_2(),
    };
    if on { c } else { alpha(c, 0.45) }
}

/// A button: words, with or without an icon before them.
pub(crate) fn labelled<'a>(icon: Option<&Icon>, label: impl Into<String>, kind: Btn, size: Size, msg: Option<Message>) -> Button<'a, Message> {
    let mut face = row![].spacing(6).align_y(Alignment::Center);
    if let Some(i) = icon {
        face = face.push(tinted(i, size.icon() - 1.0, ink(kind, msg.is_some())));
    }
    let face = face.push(text(label.into()).size(size.text()).font(MEDIUM).wrapping(text::Wrapping::None));
    // An icon weighs less than a word: a hair less room on its side keeps the pair centred.
    let side = if kind == Btn::Link { 0.0 } else { size.side() };
    let left = if icon.is_some() && side > 0.0 { side - 2.0 } else { side };
    button(container(face).center_y(Length::Fill))
        .height(size.height())
        .padding(Padding { top: 0.0, bottom: 0.0, left, right: side })
        .style(btn_style(kind, size))
        .on_press_maybe(msg)
}

/// A dialog's or a page's button.
pub(crate) fn btn<'a>(label: impl Into<String>, kind: Btn, msg: Option<Message>) -> El<'a> {
    labelled(None, label, kind, Size::L, msg).into()
}

/// The same, with an icon before its label.
pub(crate) fn icon_text_btn<'a>(icon: &Icon, label: impl Into<String>, kind: Btn, msg: Option<Message>) -> El<'a> {
    labelled(Some(icon), label, kind, Size::L, msg).into()
}

/// A square button showing only an icon.
pub(crate) fn icon_face<'a>(icon: &Icon, kind: Btn, size: Size, msg: Option<Message>) -> Button<'a, Message> {
    let face = container(tinted(icon, size.icon(), ink(kind, msg.is_some()))).center(size.height());
    button(face).padding(0).style(btn_style(kind, size)).on_press_maybe(msg)
}

/// The same, saying what it does when the pointer rests on it.
pub(crate) fn icon_btn<'a>(icon: &Icon, label: &'a str, kind: Btn, size: Size, msg: Option<Message>) -> El<'a> {
    tip(icon_face(icon, kind, size, msg), label, tooltip::Position::Bottom)
}

/// An icon that switches something on and off: on, it stands on the ground of what is current.
pub(crate) fn icon_toggle<'a>(icon: &Icon, label: &'a str, on: bool, size: Size, msg: Message) -> El<'a> {
    let face = container(tinted(icon, size.icon(), if on { theme::text() } else { theme::text_2() })).center(size.height());
    let b = button(face).padding(0).on_press(msg).style(row_style(on, size.radius()));
    tip(b, label, tooltip::Position::Bottom)
}

/// The small ✕ that takes one thing away.
pub(crate) fn close_btn<'a>(msg: Message) -> Button<'a, Message> {
    button(container(tinted(&X, 11.0, theme::text_3())).center(18)).padding(0).on_press(msg).style(|_, st| button::Style {
        border: Border { radius: 5.0.into(), ..Default::default() },
        ..row_style(false, 5.0)(&Theme::Dark, st)
    })
}

/// A line of a list that can be pressed: the current one on a wash, one under the pointer on
/// a lighter one. The same for servers, files, pages and menus.
pub(crate) fn row_style(on: bool, radius: f32) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |_, st| button::Style {
        background: match st {
            _ if on => Some(theme::selected()),
            button::Status::Hovered => Some(theme::hover()),
            button::Status::Pressed => Some(theme::selected()),
            _ => None,
        }
        .map(Background::Color),
        text_color: theme::text(),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    }
}

/// One of a few, side by side in a trough: the chosen one is raised out of it.
pub(crate) fn segmented<'a>(items: impl IntoIterator<Item = (String, bool, Message)>, wide: bool) -> El<'a> {
    let width = if wide { Length::Fill } else { Length::Shrink };
    let items = items.into_iter().map(|(label, on, msg)| {
        button(container(text(label).size(theme::FS_S).font(MEDIUM).wrapping(text::Wrapping::None)).center_y(Length::Fill).center_x(width))
            .width(width)
            .height(Size::S.height())
            .padding([0, 12])
            .on_press(msg)
            .style(move |_, st| {
                let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: on.then_some(Background::Color(theme::segment())),
                    text_color: if on || hover { theme::text() } else { theme::text_2() },
                    border: Border { color: if on { theme::edge() } else { Color::TRANSPARENT }, width: 1.0, radius: Size::S.radius().into() },
                    shadow: if on { LIFT } else { Shadow::default() },
                    ..Default::default()
                }
            })
            .into()
    });
    container(iced::widget::Row::with_children(items))
        .padding(2)
        .width(width)
        .style(|_| container::Style { background: Some(Background::Color(theme::trough())), border: Border { radius: Size::L.radius().into(), ..Default::default() }, ..Default::default() })
        .into()
}

// ------------------------------------------------------------------ fields

/// Text in every field sits on a line this tall, whatever its face, so fields keep their height.
const FIELD_LINE: f32 = 16.0;

/// A field's edge and ground. The keyboard's place is ringed in the system's blue, as
/// everywhere on a Mac: that hue says "typing goes here" and nothing else.
fn field_box(focused: bool, hovered: bool) -> (Background, Border) {
    let (color, width) = if focused {
        (theme::focus(), 2.0)
    } else {
        (if hovered { theme::line_2() } else { theme::edge() }, 1.0)
    };
    (Background::Color(theme::field()), Border { color, width, radius: Size::L.radius().into() })
}

pub(crate) fn input_style(_: &Theme, status: text_input::Status) -> text_input::Style {
    let (background, border) = field_box(matches!(status, text_input::Status::Focused { .. }), matches!(status, text_input::Status::Hovered));
    text_input::Style { background, border, icon: theme::text_3(), placeholder: theme::text_3(), value: theme::text(), selection: theme::selection() }
}

/// Text field without a box (inside something that is one already).
pub(crate) fn bare_input_style(t: &Theme, status: text_input::Status) -> text_input::Style {
    text_input::Style { background: Background::Color(Color::TRANSPARENT), border: Border::default(), ..input_style(t, status) }
}

/// A field of a form.
pub(crate) fn field<'a>(placeholder: &str, value: &str) -> TextInput<'a, Message> {
    text_input(placeholder, value).size(theme::FS_M).line_height(iced::Pixels(FIELD_LINE)).padding([8, 11]).style(input_style)
}

/// A field whose content is typed as code (a path, an address, a key): the fixed-width face,
/// which runs large, a step smaller.
pub(crate) fn code_field<'a>(placeholder: &str, value: &str) -> TextInput<'a, Message> {
    field(placeholder, value).font(crate::ui::typed_font(value)).size(theme::FS_S)
}

/// A field of several lines.
pub(crate) fn area<'a>(content: &'a text_editor::Content, placeholder: impl text::IntoFragment<'a>, height: f32, on: fn(text_editor::Action) -> Message) -> El<'a> {
    text_editor(content)
        .placeholder(placeholder)
        .on_action(on)
        .font(crate::fonts::mono())
        .size(theme::FS_S)
        .height(height)
        .padding([8, 11])
        .style(|_, st| {
            let (background, border) = field_box(matches!(st, text_editor::Status::Focused { .. }), matches!(st, text_editor::Status::Hovered));
            text_editor::Style { background, border, placeholder: theme::text_3(), value: theme::text(), selection: theme::selection() }
        })
        .into()
}

/// A search field. The glass wakes up with something to look for; at the other end is the
/// shortcut that leads here, or, once something is typed, a way to empty it. Enter does `go`.
pub(crate) fn search<'a>(placeholder: &str, value: &str, id: Option<&'static str>, size: Size, on: fn(String) -> Message, go: Option<Message>, keys: Option<&'static str>) -> El<'a> {
    let y = (size.height() - FIELD_LINE) / 2.0;
    let empty = value.is_empty();
    let mut input = field(placeholder, value).padding(Padding { top: y, bottom: y, left: 30.0, right: if empty && keys.is_none() { 10.0 } else { 34.0 } }).on_input(on).on_submit_maybe(go).style(move |t, st| {
        let s = input_style(t, st);
        text_input::Style { border: Border { radius: size.radius().into(), ..s.border }, ..s }
    });
    if size != Size::L {
        input = input.size(theme::FS_S);
    }
    if let Some(id) = id {
        input = input.id(id);
    }
    let glass = container(tinted(&SEARCH, 13.0, if empty { theme::text_3() } else { theme::text() })).padding(Padding::ZERO.left(10.0)).center_y(size.height());
    let at_end = |e: El<'a>, right: f32| container(e).align_right(Length::Fill).center_y(size.height()).padding(Padding::ZERO.right(right));
    let mut layers = stack![input, glass].height(size.height());
    if !empty {
        layers = layers.push(at_end(close_btn(on(String::new())).into(), (size.height() - 18.0) / 2.0));
    } else if let Some(k) = keys {
        layers = layers.push(at_end(text(k).size(theme::FS_XS).color(theme::text_3()).into(), 10.0));
    }
    layers.into()
}

/// A line of a search's results, with what was looked for marked in it. One in the code face
/// is an address: it goes on to a second line, as a part of one would read as another.
pub(crate) fn found<'a>(line: &str, query: &str, size: f32, font: iced::Font, color: Color) -> El<'a> {
    let mut hits: Vec<_> = query.split_whitespace().filter_map(|w| crate::hangul::find(line, w)).collect();
    hits.sort_by_key(|r| r.start);
    let (mut spans, mut at) = (Vec::<text::Span<'a, (), iced::Font>>::new(), 0);
    for r in hits {
        let start = r.start.max(at);
        if start < r.end {
            spans.push(span(line[at..start].to_string()));
            spans.push(span(line[start..r.end].to_string()).color(theme::text()).background(alpha(theme::focus(), 0.30)).border(Border { radius: 3.0.into(), ..Default::default() }));
            at = r.end;
        }
    }
    let wrap = if font == crate::fonts::mono() { text::Wrapping::WordOrGlyph } else { text::Wrapping::None };
    if at == 0 {
        return text(line.to_string()).size(size).font(font).color(color).wrapping(wrap).into();
    }
    spans.push(span(line[at..].to_string()));
    rich_text(spans).size(size).font(font).color(color).wrapping(wrap).into()
}

/// A drop-down as tall as a field, with one thin chevron.
pub(crate) fn picker<'a, T>(options: Vec<T>, selected: Option<T>, on: impl Fn(T) -> Message + 'a) -> iced::widget::PickList<'a, T, Vec<T>, T, Message>
where
    T: ToString + PartialEq + Clone + 'a,
{
    pick_list(options, selected, on)
        .text_size(theme::FS_M)
        .text_line_height(iced::Pixels(FIELD_LINE))
        .padding([8, 11])
        .handle(pick_list::Handle::Static(pick_list::Icon {
            font: crate::fonts::HACK,
            code_point: '\u{eab4}',
            size: Some(12.0.into()),
            line_height: text::LineHeight::default(),
            shaping: text::Shaping::Basic,
        }))
        .style(|_, status| {
            let open = matches!(status, pick_list::Status::Opened { .. });
            let hover = matches!(status, pick_list::Status::Hovered);
            pick_list::Style {
                text_color: theme::text(),
                placeholder_color: theme::text_3(),
                handle_color: theme::text_2(),
                background: Background::Color(if open || hover { theme::raised_hover() } else { theme::raised() }),
                border: Border { color: if open { theme::line_2() } else { theme::edge() }, width: 1.0, radius: Size::L.radius().into() },
            }
        })
        .menu_style(|_| iced::overlay::menu::Style {
            background: Background::Color(theme::bg_2()),
            border: Border { color: theme::line_2(), width: 1.0, radius: Size::L.radius().into() },
            text_color: theme::text_2(),
            selected_text_color: theme::text(),
            selected_background: Background::Color(theme::selected()),
            shadow: crate::ui::float_shadow(),
        })
}

// ------------------------------------------------------------------ menus, marks

/// Corner of a menu, and the room round its rows: a row's corner is what is left of it.
const MENU_R: f32 = 10.0;
const MENU_PAD: f32 = 4.0;

/// The card a menu's rows sit on.
pub(crate) fn menu_card<'a>(width: f32, rows: impl IntoIterator<Item = El<'a>>) -> El<'a> {
    container(Column::with_children(rows))
        .padding(MENU_PAD)
        .width(width)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::bg_2())),
            border: Border { color: theme::line_2(), width: 1.0, radius: MENU_R.into() },
            shadow: crate::ui::float_shadow(),
            ..Default::default()
        })
        .into()
}

/// The ground of a menu's row, for one with more in it than a word.
pub(crate) fn menu_row_style(t: &Theme, st: button::Status) -> button::Style {
    row_style(false, MENU_R - MENU_PAD)(t, st)
}

/// One thing a menu does.
pub(crate) fn menu_item<'a>(label: &'a str, color: Color, msg: Option<Message>) -> El<'a> {
    let color = if msg.is_some() { color } else { alpha(theme::text_3(), 0.6) };
    button(container(text(label).size(theme::FS_M).color(color)).center_y(Length::Fill))
        .width(Length::Fill)
        .height(Size::M.height())
        .padding([0, 10])
        .on_press_maybe(msg)
        .style(menu_row_style)
        .into()
}

/// A small coloured word: what kind of thing this is.
pub(crate) fn tag<'a>(label: impl Into<String>, c: Color) -> Container<'a, Message> {
    container(text(label.into()).size(theme::FS_XS).font(MEDIUM).color(c).wrapping(text::Wrapping::None)).padding([0, 6]).center_y(18).style(move |_| container::Style {
        background: Some(Background::Color(alpha(c, 0.14))),
        border: Border { radius: 5.0.into(), ..Default::default() },
        ..Default::default()
    })
}

/// A tag that can be pressed, in its own colour.
pub(crate) fn tint_btn<'a>(content: impl Into<Element<'a, Message>>, c: Color, height: f32, msg: Message) -> Button<'a, Message> {
    button(container(content).center_y(Length::Fill)).height(height).padding([0, 8]).on_press(msg).style(move |_, st| button::Style {
        background: Some(Background::Color(alpha(
            c,
            match st {
                button::Status::Hovered => 0.22,
                button::Status::Pressed => 0.30,
                _ => 0.14,
            },
        ))),
        text_color: c,
        border: Border { radius: Size::S.radius().into(), ..Default::default() },
        ..Default::default()
    })
}

/// A choice offered in a row of them (a group, a common port).
pub(crate) fn choice<'a>(label: impl Into<String>, on: bool, msg: Message) -> El<'a> {
    button(container(text(label.into()).size(theme::FS_S)).center_y(Length::Fill))
        .height(Size::S.height())
        .padding([0, 9])
        .on_press(msg)
        .style(move |t, st| {
            let s = btn_style(Btn::Plain, Size::S)(t, st);
            button::Style {
                background: if on { Some(Background::Color(theme::selected())) } else { s.background },
                border: Border { color: if on { theme::line_2() } else { s.border.color }, ..s.border },
                text_color: if on { theme::text() } else { theme::text_2() },
                shadow: Shadow::default(),
                ..s
            }
        })
        .into()
}

/// A box that is neither a button nor a field: something to read, set apart.
pub(crate) fn inset(_: &Theme) -> container::Style {
    container::Style { background: Some(Background::Color(theme::field())), border: Border { color: theme::line(), width: 1.0, radius: Size::L.radius().into() }, ..Default::default() }
}

/// A notice inside a dialog or a card, on a wash of what it is about.
pub(crate) fn notice(c: Color) -> impl Fn(&Theme) -> container::Style {
    move |_| container::Style { background: Some(Background::Color(alpha(c, 0.10))), border: Border { radius: Size::L.radius().into(), ..Default::default() }, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_answers_the_pointer_and_the_press() {
        for kind in [Btn::Primary, Btn::Plain, Btn::Ghost, Btn::Danger] {
            let bg = |st| btn_style(kind, Size::M)(&Theme::Dark, st).background;
            let (rest, hover, press) = (bg(button::Status::Active), bg(button::Status::Hovered), bg(button::Status::Pressed));
            assert!(rest != hover && hover != press && press != rest);
        }
    }

    #[test]
    fn a_field_and_the_button_beside_it_are_the_same_height() {
        let mut ui = iced_test::simulator(El::from(
            row![container(field("", "field")).id("field"), container(code_field("", "code")).id("code"), container(picker(vec!["a"], Some("a"), |_| Message::HostView)).id("pick"), container(btn("ok", Btn::Primary, None)).id("btn")].spacing(8),
        ));
        for id in ["field", "code", "pick", "btn"] {
            assert_eq!(ui.find(iced::widget::Id::new(id)).unwrap().bounds().height, Size::L.height(), "{id}");
        }
    }
}
