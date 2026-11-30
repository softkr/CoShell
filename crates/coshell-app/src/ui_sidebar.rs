//! Left sidebar: servers grouped like a tree, snippets and the active
//! session card.

use crate::i18n::tr;
use iced::widget::{Space, button, column, container, mouse_area, row, svg, text, text_input};
use iced::{Alignment, Background, Border, Color, Length, Padding};

use crate::app::{CoShell, Message, Phase, SIDEBAR_SEARCH_INPUT, SidebarTab};
use crate::context_menu::ContextMenu;
use crate::hosts::Env;
use crate::icons::{CHEVRON_DOWN, DOCK_TERMINAL, PLUG, PLUS, SEARCH, UNPLUG};
use crate::theme::{self, alpha};
use crate::ui::{El, R_CONTROL, SEMIBOLD, fill, mono};

/// Width of a lit server card's edge, and how fast its light turns (radians a second).
const CARD_GLOW_W: f32 = 1.5;
const CARD_GLOW_SPEED: f32 = 2.4;
/// How far a card under the pointer lifts (px).
const CARD_LIFT: f32 = 2.0;
/// A lit card's face: the card colour as it looks on the side panel, but opaque, so the
/// light behind it shows only along the edge and not through what is written on it.
const CARD_LIT_FACE: Color = Color::from_rgb(0x1F as f32 / 255.0, 0x1C as f32 / 255.0, 0x24 as f32 / 255.0);

/// Width of a host's right-click menu.
const HOST_MENU_W: f32 = 140.0;
/// The connect / disconnect icon on the hovered host row.
pub const HOST_ACTION: &str = "sidebar-host-action";

pub fn sidebar(app: &CoShell) -> El<'_> {
    let content: El<'_> = match app.sidebar_tab {
        SidebarTab::Servers => servers(app),
        // The file panel has its own path bar instead of the search field.
        SidebarTab::Files => {
            let col = column![head(app), container(crate::ui_files::panel(app)).height(Length::Fill)];
            return container(col).width(app.settings.sidebar_width).height(Length::Fill).style(fill(theme::SIDEBAR)).into();
        }
    };
    // The search field is always there, like Finder's.
    let field = text_input(tr("호스트명, IP 검색..."), &app.host_filter)
        .id(SIDEBAR_SEARCH_INPUT)
        .on_input(Message::HostFilter)
        .size(12)
        .padding(0)
        .style(crate::ui::bare_input_style);
    let search = container(row![crate::icons::tinted(&SEARCH, 13.0, theme::TEXT_3), field].spacing(7).align_y(Alignment::Center))
        .padding([7, 10])
        .style(|_| container::Style {
            background: Some(Background::Color(alpha(Color::WHITE, 0.06))),
            border: Border { radius: crate::ui::R_ROW.into(), ..Default::default() },
            ..Default::default()
        });
    let mut col = column![head(app), container(search).padding(Padding { top: 0.0, right: 12.0, bottom: 10.0, left: 12.0 })];
    col = col.push(crate::ui::scroll(container(content).padding(Padding { top: 0.0, right: 10.0, bottom: 8.0, left: 10.0 })).height(Length::Fill));
    container(col).width(app.settings.sidebar_width).height(Length::Fill).style(fill(theme::SIDEBAR)).into()
}

/// The panel's name (the dock picks which panel) and its add button.
fn head(app: &CoShell) -> El<'_> {
    let icon = |h: &'static std::sync::LazyLock<iced::widget::svg::Handle>, size: f32, label: &'static str, msg: Message| -> El<'static> {
        let b = button(container(crate::icons::tinted(h, size, theme::TEXT_2)).center(28)).padding(0).on_press(msg).style(|_, st| button::Style {
            background: Some(Background::Color(if matches!(st, button::Status::Hovered) { theme::BG_3 } else { theme::BG_2 })),
            border: Border { color: theme::LINE, width: 1.0, radius: R_CONTROL.into() },
            ..Default::default()
        });
        crate::ui::tip(b, label, iced::widget::tooltip::Position::Bottom)
    };
    let (name, add) = match app.sidebar_tab {
        SidebarTab::Servers => (tr("서버"), Some(icon(&PLUS, 16.0, tr("새 호스트 추가"), Message::HostNewIn(None)))),
        // The files of the server in front: named after it.
        SidebarTab::Files => (app.active_tab().map_or(tr("파일"), |t| t.display_name()), None),
    };
    let mut line = row![text(name).size(13).font(SEMIBOLD).color(theme::TEXT), Space::new().width(Length::Fill)].align_y(Alignment::Center).height(28);
    if let Some(add) = add {
        line = line.push(add);
    }
    container(line).padding(Padding { top: 12.0, right: 12.0, bottom: 10.0, left: 14.0 }).into()
}

/// Width of the dock's column, and the side of its buttons.
pub const DOCK_W: f32 = 60.0;
const DOCK_BTN: f32 = 40.0;
const DOCK_R: f32 = 16.0;

/// One of the dock's buttons. `lit`: what it opens is showing, so it is tinted with
/// `tone` and a bar of that colour stands beside it.
fn dock_item<'a>(icon: &'static std::sync::LazyLock<iced::widget::svg::Handle>, label: &'a str, lit: Option<(Color, Color)>, msg: Message) -> El<'a> {
    let on = lit.is_some();
    let (tone, ink) = lit.unwrap_or((Color::WHITE, theme::SLATE_300));
    let b = button(container(crate::icons::tinted(icon, 20.0, ink)).center(DOCK_BTN)).padding(0).on_press(msg).style(move |_, st| {
        let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(alpha(tone, if on { 0.2 } else if hover { 0.12 } else { 0.055 }))),
            border: Border { color: if on { alpha(tone, 0.45) } else { theme::LINE }, width: 1.0, radius: 12.0.into() },
            ..Default::default()
        }
    });
    let bar = container(Space::new()).width(3).height(16).style(move |_| container::Style {
        background: on.then_some(Background::Color(tone)),
        border: Border { radius: crate::ui::R_PILL.into(), ..Default::default() },
        ..Default::default()
    });
    row![bar, crate::ui::tip(b, label, iced::widget::tooltip::Position::Right)].spacing(3).align_y(Alignment::Center).into()
}

/// A connected server's button in the dock, found on screen by tests.
pub fn dock_server_id(tab: crate::app::TabId) -> String {
    format!("dock-server-{tab}")
}

/// The dock down the left edge: the servers, the conversation, the search, then a button for
/// each connected server (its files), and the settings at the foot.
pub fn dock(app: &CoShell) -> El<'_> {
    let ember = (theme::EMBER, theme::EMBER_HI);
    let panel = |tab: SidebarTab| (app.settings.sidebar_open && app.sidebar_tab == tab).then_some(ember);
    let chat = app.ask.as_ref().is_some_and(|(id, _)| Some(*id) == app.active).then_some((theme::SKY, theme::SKY));
    let top = column![
        dock_item(&crate::icons::DOCK_TERMINAL, tr("서버"), panel(SidebarTab::Servers), Message::DockTab(SidebarTab::Servers)),
        dock_item(&crate::icons::SPARKLES, tr("AI 대화 (⌘L)"), chat, Message::AiToggle),
        dock_item(&SEARCH, tr("서버 검색 · 명령 (⌘K)"), None, Message::OpenPalette),
    ]
    .spacing(8);
    // Each connected server, by what it runs: its files in the side panel.
    let servers: Vec<&crate::app::Tab> = app.tabs.iter().filter(|t| !t.is_local() && !t.exited && matches!(t.phase, Phase::Live(_))).collect();
    let top = if servers.is_empty() {
        top
    } else {
        let rule = container(Space::new()).width(DOCK_BTN - 12.0).height(1).style(fill(theme::LINE_2));
        let mut top = top.push(container(rule).width(DOCK_BTN + 6.0).center_x(DOCK_BTN + 6.0));
        for t in servers {
            let icon = t.stats.as_ref().and_then(|s| s.os.as_deref()).map_or(&DOCK_TERMINAL, crate::ui_term::system_icon);
            let lit = (app.active == Some(t.id) && app.settings.sidebar_open && app.sidebar_tab == SidebarTab::Files).then_some(ember);
            top = top.push(container(dock_item(icon, t.display_name(), lit, Message::DockServer(t.id))).id(iced::widget::Id::from(dock_server_id(t.id))));
        }
        top
    };
    let foot = dock_item(&crate::icons::GRID, tr("설정 (⌘,)"), None, Message::SettingsOpen);
    let pill = container(column![top, Space::new().height(Length::Fill), foot])
        .padding(Padding { top: 8.0, right: 6.0, bottom: 8.0, left: 0.0 })
        .height(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(alpha(Color::WHITE, 0.035))),
            border: Border { color: theme::LINE, width: 1.0, radius: DOCK_R.into() },
            ..Default::default()
        });
    container(crate::ui::lit(pill, DOCK_R)).padding(Padding { top: 8.0, right: 4.0, bottom: 8.0, left: 4.0 }).width(DOCK_W).height(Length::Fill).style(fill(theme::SIDEBAR)).into()
}

/// A group's chevron, `open` (0 → 1) of the way from pointing right to pointing down.
fn chevron<'a>(open: f32, color: Color) -> El<'a> {
    let s = svg(std::sync::LazyLock::force(&CHEVRON_DOWN).clone()).width(14).height(14).style(move |_, _| svg::Style { color: Some(color) });
    if open >= 1.0 { s.into() } else { s.rotation(iced::Radians(-std::f32::consts::FRAC_PI_2 * (1.0 - open))).into() }
}

/// A server's connection, as its dot shows it.
#[derive(Clone, Copy, PartialEq)]
enum Link {
    Off,
    Connecting,
    On,
}

/// Corner radius of a server's card.
const SERVER_R: f32 = 12.0;
/// Space between the servers of a group, and above and below a server's line: less for one
/// that is not connected, so a long list of them stays short.
const ROW_GAP: f32 = 3.0;
const ROW_PAD: f32 = 8.0;
const ROW_PAD_IDLE: f32 = 5.0;
/// Size of a server's dot and the room round it for its pulse.
const PULSE_BOX: f32 = 16.0;
const PULSE_DOT: f32 = 8.0;

/// A server's connection as a dot. Connected, it breathes and sends out a ripple;
/// connecting, a short arc runs round it; otherwise it is still.
struct Pulse {
    colour: Color,
    link: Link,
    /// Seconds on the app's clock.
    t: f32,
}

impl<M> iced::widget::canvas::Program<M> for Pulse {
    type State = ();

    fn draw(&self, _: &(), renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        use iced::widget::canvas::{Frame, Path, Stroke, path::Arc};
        let mut frame = Frame::new(renderer, bounds.size());
        let c = frame.center();
        let r = PULSE_DOT / 2.0;
        let room = bounds.width.min(bounds.height) / 2.0 - 0.5;
        match self.link {
            Link::On => {
                // A ripple every two seconds, spreading and fading.
                let ripple = (self.t / 2.0).fract();
                frame.stroke(&Path::circle(c, r + (room - r) * ripple), Stroke::default().with_width(1.2).with_color(alpha(self.colour, 0.6 * (1.0 - ripple))));
                let breath = 0.5 + 0.5 * (self.t * 2.4).sin();
                frame.fill(&Path::circle(c, r + 1.5), alpha(self.colour, 0.18 + 0.17 * breath));
            }
            Link::Connecting => {
                let start = self.t * 6.0;
                let arc = Path::new(|p| p.arc(Arc { center: c, radius: room - 1.0, start_angle: iced::Radians(start), end_angle: iced::Radians(start + 2.2) }));
                frame.stroke(&arc, Stroke::default().with_width(1.6).with_color(alpha(self.colour, 0.9)));
            }
            Link::Off => {}
        }
        frame.fill(&Path::circle(c, r), if self.link == Link::Off { alpha(self.colour, 0.75) } else { self.colour });
        vec![frame.into_geometry()]
    }
}

/// A server group's widget, found on screen by tests.
pub fn group_id(label: &str) -> String {
    format!("server-group-{label}")
}

/// Corner radius of a group's widget, and the size of its mark.
const GROUP_R: f32 = 18.0;
const GROUP_MARK: f32 = 16.0;

/// A group's mark: a ring in its environment's colour round a dot, like a dial's centre.
struct GroupMark {
    colour: Color,
}

impl<M> iced::widget::canvas::Program<M> for GroupMark {
    type State = ();

    fn draw(&self, _: &(), renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        use iced::widget::canvas::{Frame, Path, Stroke};
        let mut frame = Frame::new(renderer, bounds.size());
        let c = frame.center();
        let r = bounds.width.min(bounds.height) / 2.0 - 1.0;
        frame.stroke(&Path::circle(c, r), Stroke::default().with_width(1.5).with_color(self.colour));
        frame.fill(&Path::circle(c, r * 0.38), self.colour);
        vec![frame.into_geometry()]
    }
}

/// The dashed line under a group's title.
struct Dashes;

impl<M> iced::widget::canvas::Program<M> for Dashes {
    type State = ();

    fn draw(&self, _: &(), renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        use iced::widget::canvas::{Frame, Path};
        let mut frame = Frame::new(renderer, bounds.size());
        let (dash, gap): (f32, f32) = (4.0, 3.0);
        let mut x = 4.0;
        while x < bounds.width - 4.0 {
            frame.fill(&Path::rectangle(iced::Point::new(x, 0.0), iced::Size::new(dash.min(bounds.width - 4.0 - x), 1.0)), theme::LINE_2);
            x += dash + gap;
        }
        vec![frame.into_geometry()]
    }
}

/// Size of a load ring, and how much of a full turn it spans (open at the bottom, like a gauge).
const RING_D: f32 = 34.0;
const RING_SWEEP: f32 = 0.75;

/// A load (0–100) as a ring: a grey track, the value in its load colour, the figure inside.
struct Ring {
    value: u8,
}

impl<M> iced::widget::canvas::Program<M> for Ring {
    type State = ();

    fn draw(&self, _: &(), renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        use iced::widget::canvas::{Frame, Path, Stroke, path::Arc};
        let mut frame = Frame::new(renderer, bounds.size());
        let c = frame.center();
        let r = bounds.width.min(bounds.height) / 2.0 - 2.5;
        let start = std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * (1.0 - RING_SWEEP) / 2.0;
        let arc = |to: f32| Path::new(|p| p.arc(Arc { center: c, radius: r, start_angle: iced::Radians(start), end_angle: iced::Radians(start + std::f32::consts::TAU * RING_SWEEP * to) }));
        let line = |colour| Stroke { line_cap: iced::widget::canvas::LineCap::Round, ..Stroke::default().with_width(3.0).with_color(colour) };
        frame.stroke(&arc(1.0), line(alpha(Color::WHITE, 0.1)));
        let v = f32::from(self.value.min(100)) / 100.0;
        if v > 0.0 {
            frame.stroke(&arc(v), line(load_colour(self.value)));
        }
        vec![frame.into_geometry()]
    }
}

/// A connected server's system tile, and the space between its load rings.
const TILE: f32 = 30.0;
const RING_GAP: f32 = 12.0;

/// A load ring with its figure inside and what it measures under it.
fn ring<'a>(label: &'static str, value: u8) -> El<'a> {
    ring_owned(label.to_string(), value)
}

fn ring_owned<'a>(label: String, value: u8) -> El<'a> {
    let dial = iced::widget::stack![
        iced::widget::canvas(Ring { value }).width(RING_D).height(RING_D),
        container(text(format!("{value}%")).size(9).font(crate::fonts::MONO).color(theme::TEXT)).center(RING_D),
    ];
    column![dial, text(label).size(8.5).font(crate::ui::MEDIUM).color(theme::TEXT_3)].spacing(0).align_x(Alignment::Center).into()
}

/// Environments in the order the sidebar lists them, with their header colour.
fn env_groups() -> [(Env, &'static str, Color); 4] {
    [
        (Env::Prod, tr("운영"), theme::WARN),
        (Env::Stage, tr("스테이징"), theme::INFO),
        (Env::Dev, tr("개발"), theme::OK),
        (Env::None, tr("기타"), theme::TEXT_2),
    ]
}

/// Hosts grouped by environment; a row opens the server (or switches to its open tab).
fn servers(app: &CoShell) -> El<'_> {
    let q = app.host_filter.trim().to_lowercase();
    let active_alias = app.active_tab().filter(|_| !app.host_view).and_then(|t| t.alias.clone());
    let mut col = column![].spacing(12);
    let mut any = false;
    // Rows on screen so far, for their turn in the entrance.
    let mut shown_rows = 0;
    for (env, label, color) in env_groups() {
        let items: Vec<&coshell_ssh::config::HostEntry> = app
            .hosts
            .iter()
            .filter(|e| app.env_of(&e.alias) == env)
            .filter(|e| q.is_empty() || format!("{} {} {}", app.display_of(&e.alias), e.alias, e.host()).to_lowercase().contains(&q))
            .collect();
        if items.is_empty() {
            continue;
        }
        any = true;
        let key = label.to_string();
        let collapsed = app.collapsed_groups.contains(&key);
        // A group is one widget: its mark and name, how many, and a fold.
        let header = button(
            row![
                iced::widget::canvas(GroupMark { colour: color }).width(GROUP_MARK).height(GROUP_MARK),
                text(label).size(13.5).font(SEMIBOLD).color(theme::TEXT),
                Space::new().width(Length::Fill),
                text(items.len().to_string()).size(11.5).font(crate::fonts::MONO).color(theme::TEXT_3),
                chevron(app.group_folding(&key).unwrap_or(if collapsed { 0.0 } else { 1.0 }), theme::TEXT_3),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([6, 8])
        .on_press(Message::GroupToggle(key.clone()))
        .style(|_, st| button::Style {
            background: matches!(st, button::Status::Hovered).then_some(Background::Color(alpha(theme::BG_3, 0.6))),
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        });
        // Folding open or shut, the rows show while they move.
        let folding = app.group_folding(&key);
        let mut rows = column![].spacing(ROW_GAP);
        if !collapsed || folding.is_some() {
            for e in items {
                let alias = e.alias.clone();
                let open_tab = app.tabs.iter().find(|t| t.alias.as_deref() == Some(alias.as_str()));
                let active = active_alias.as_deref() == Some(alias.as_str());
                let menu_open = app.host_menu.as_deref() == Some(alias.as_str());
                let hovered = app.host_hover.as_deref() == Some(alias.as_str());
                // Connecting takes the plug icon, so a stray click on the row does nothing.
                let msg = open_tab.map(|t| Message::Activate(t.id));
                let disk = open_tab.and_then(|t| t.stats.as_ref()).map(|s| s.disk).filter(|d| *d >= 85);
                let link = match open_tab {
                    Some(t) if !t.exited && matches!(t.phase, Phase::Live(_)) => Link::On,
                    Some(t) if !t.exited && matches!(t.phase, Phase::Connecting) => Link::Connecting,
                    _ => Link::Off,
                };
                let on = link == Link::On;
                // Not connected: a quiet line in a list. A card is for a server that is in use.
                let idle = link == Link::Off && !active;
                let stats = open_tab.and_then(|t| t.stats.as_ref()).filter(|_| on);
                // What it runs, once it has said so; a terminal until then.
                let icon = stats.and_then(|s| s.os.as_deref()).map_or(&DOCK_TERMINAL, crate::ui_term::system_icon);
                let tile = container(crate::icons::tinted(icon, 14.0, if on { theme::TEXT } else { theme::TEXT_3 })).center(TILE).style(move |_| container::Style {
                    background: Some(Background::Color(if on { alpha(color, 0.18) } else { alpha(Color::WHITE, 0.05) })),
                    border: Border { radius: 9.0.into(), ..Default::default() },
                    ..Default::default()
                });
                let names = column![
                    // A name is prose (often Korean): the interface's face. The address under it is data.
                    text(app.display_of(&alias)).size(13).font(crate::ui::MEDIUM).color(if idle { theme::SLATE_300 } else { theme::TEXT }).wrapping(text::Wrapping::None),
                    text(e.host().to_string()).size(10).font(crate::fonts::MONO).color(if active || on { theme::TEXT_2 } else { theme::TEXT_3 }).wrapping(text::Wrapping::None),
                ]
                .spacing(1);
                // What it runs is only known (and only matters) once it is in use.
                let mut line = row![].spacing(10).align_y(Alignment::Center);
                if !idle {
                    line = line.push(tile);
                }
                line = line.push(container(names).width(Length::Fill).clip(true));
                if let Some(d) = disk {
                    line = line.push(container(mono(format!("{d}%"), 10.0, theme::WARN)).padding([1, 6]).style(move |_| container::Style {
                        background: Some(Background::Color(alpha(theme::WARN, 0.15))),
                        border: Border { radius: 999.0.into(), ..Default::default() },
                        ..Default::default()
                    }));
                }
                // The dot is the connection alone: green and breathing while connected, an arc
                // running round it while connecting, and none at all otherwise.
                if link != Link::Off {
                    let colour = if on { theme::OK } else { theme::INFO };
                    line = line.push(iced::widget::canvas(Pulse { colour, link, t: crate::motion::seconds() }).width(PULSE_BOX).height(PULSE_BOX));
                }
                // The action comes with the pointer; a server not in use shows none until then.
                line = line.push(if idle && !(hovered || menu_open) { El::from(Space::new().width(24).height(24)) } else { link_icon(open_tab, &alias, hovered || menu_open) });
                let lit = hovered && !menu_open;
                let pad_y = if idle { ROW_PAD_IDLE } else { ROW_PAD };
                // Connected: its load as rings under its name, like gauges on a desk.
                let line: El<'_> = match stats {
                    Some(s) => {
                        let mount = if s.disk_mount.is_empty() { "/" } else { s.disk_mount.as_str() };
                        let mut rings = row![ring("CPU", s.cpu), ring("MEM", s.mem), ring_owned(format!("DISK {mount}"), s.disk)].spacing(RING_GAP).align_y(Alignment::Center);
                        // How quickly it answers, beside its gauges.
                        if let Some(ms) = s.latency_ms {
                            rings = rings.push(Space::new().width(Length::Fill)).push(text(format!("{ms}ms")).size(10).font(crate::fonts::MONO).color(if ms < 150 { theme::OK } else { theme::WARN }).wrapping(text::Wrapping::None));
                        }
                        column![line, row![Space::new().width(TILE + 10.0), rings.width(Length::Fill)]].spacing(6).into()
                    }
                    None => line.into(),
                };
                let row_btn = button(line).width(Length::Fill).padding(if lit { Padding::from([pad_y - CARD_GLOW_W, 10.0 - CARD_GLOW_W]) } else { Padding::from([pad_y, 10.0]) }).on_press_maybe(msg).style(move |_, st| {
                        let hover = hovered || menu_open || matches!(st, button::Status::Hovered | button::Status::Pressed);
                        button::Style {
                            // Lines in the group's widget, not cards of their own: the open server
                            // has a wash of the accent, one under the pointer a lighter one.
                            background: Some(Background::Color(if lit {
                                // On its lit edge: opaque, so the light shows only round it.
                                CARD_LIT_FACE
                            } else if active {
                                alpha(theme::ACCENT, 0.16)
                            } else if hover {
                                alpha(Color::WHITE, 0.06)
                            } else {
                                Color::TRANSPARENT
                            })),
                            text_color: theme::TEXT,
                            border: Border {
                                color: Color::TRANSPARENT,
                                width: 0.0,
                                radius: (SERVER_R - if lit { CARD_GLOW_W } else { 0.0 }).into(),
                            },
                            ..Default::default()
                        }
                    });
                // Under the pointer: it lifts, and a light runs round its edge.
                let row_btn: El<'_> = if lit {
                    let angle = app.host_hover_since.map_or(0.0, |since| since.elapsed().as_secs_f32() * CARD_GLOW_SPEED);
                    let edge = iced::gradient::Linear::new(iced::Radians(angle)).add_stop(0.0, theme::PURPLE).add_stop(0.5, theme::BLUE).add_stop(1.0, theme::TEAL);
                    let framed = container(row_btn).padding(CARD_GLOW_W).width(Length::Fill).style(move |_| container::Style {
                        background: Some(Background::Gradient(edge.into())),
                        border: Border { radius: SERVER_R.into(), ..Default::default() },
                        shadow: iced::Shadow { color: alpha(theme::PURPLE, 0.3), offset: iced::Vector::new(0.0, 4.0), blur_radius: 16.0 },
                        ..Default::default()
                    });
                    crate::motion::Shift::new(framed, 1.0, iced::Vector::new(0.0, -CARD_LIFT), true).into()
                } else {
                    row_btn.into()
                };
                let row_btn = mouse_area(row_btn).on_enter(Message::HostHover(alias.clone(), true)).on_exit(Message::HostHover(alias.clone(), false));
                let row: El<'_> = ContextMenu::new(row_btn, Message::HostMenu(Some(alias.clone())), Message::HostMenu(None)).menu(menu_open.then(|| host_menu(app, &alias))).into();
                // The panel just opened: the rows slide in from the left, one after another.
                let row: El<'_> = match app.servers_intro() {
                    Some(elapsed) => {
                        let left = crate::motion::slide(elapsed, shown_rows);
                        crate::motion::Shift::new(row, 1.0, iced::Vector::new(-crate::motion::SLIDE_PX * left, 0.0), left < 1.0).into()
                    }
                    None => row,
                };
                shown_rows += 1;
                rows = rows.push(row);
            }
        }
        let rows: El<'_> = match folding {
            Some(open) => crate::motion::Fold::new(rows, open).into(),
            None => rows.into(),
        };
        let mut widget = column![header].spacing(6);
        if !collapsed || folding.is_some() {
            widget = widget.push(iced::widget::canvas(Dashes).width(Length::Fill).height(1)).push(rows);
        }
        let widget = container(widget).id(iced::widget::Id::from(group_id(label))).padding(Padding { top: 6.0, right: 6.0, bottom: 8.0, left: 6.0 }).width(Length::Fill).style(|_| container::Style {
            background: Some(Background::Color(alpha(Color::WHITE, 0.035))),
            border: Border { color: theme::LINE, width: 1.0, radius: GROUP_R.into() },
            ..Default::default()
        });
        col = col.push(widget);
    }
    if !any {
        return container(text(tr("일치하는 호스트가 없습니다.")).size(12).color(theme::TEXT_3)).center_x(Length::Fill).padding([32, 0]).into();
    }
    col.into()
}

/// The host's connection at a glance: a plug in its socket while connected (coloured like its
/// tab's dot), pulled apart otherwise. Hovered, it turns into the action: unplug to disconnect
/// (which asks first), plug to connect or reconnect.
fn link_icon<'a>(open_tab: Option<&crate::app::Tab>, alias: &str, hovered: bool) -> El<'a> {
    let live = open_tab.is_some_and(|t| matches!(t.phase, Phase::Live(_)) && !t.exited);
    let action = match open_tab {
        Some(t) if live => Some((&UNPLUG, tr("연결 해제"), Message::Close(t.id), theme::ERR_TX)),
        Some(t) if matches!(t.phase, Phase::Connecting) => None,
        Some(t) => Some((&PLUG, tr("다시 연결"), Message::Retry(t.id), theme::OK)),
        None => Some((&PLUG, tr("연결"), Message::HostConnect(alias.to_string()), theme::OK)),
    };
    let Some((icon, label, msg, color)) = action.filter(|_| hovered) else {
        let icon = if live { &PLUG } else { &UNPLUG };
        let color = open_tab.map_or(theme::TEXT_3, crate::ui::tab_color);
        return container(crate::icons::tinted(icon, 14.0, color)).center(24).into();
    };
    let fg = color;
    let b = button(container(crate::icons::tinted(icon, 14.0, fg)).center(24)).padding(0).on_press(msg).style(move |_, st| button::Style {
        background: Some(Background::Color(alpha(fg, if matches!(st, button::Status::Hovered | button::Status::Pressed) { 0.25 } else { 0.12 }))),
        border: Border { radius: 6.0.into(), ..Default::default() },
        ..Default::default()
    });
    container(crate::ui::tip(b, label, iced::widget::tooltip::Position::Right)).id(HOST_ACTION).into()
}

/// 편집 / 삭제 for a sidebar host. Only servers saved here can be deleted
/// (not ones from ~/.ssh/config).
fn host_menu<'a>(app: &CoShell, alias: &str) -> El<'a> {
    let item = |label: &'a str, color: Color, msg: Option<Message>| {
        button(text(label).size(12.5))
            .width(Length::Fill)
            .padding([5, 10])
            .on_press_maybe(msg)
            .style(move |_, st| {
                let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: hover.then_some(Background::Color(theme::ACCENT)),
                    text_color: match st {
                        button::Status::Disabled => theme::TEXT_3,
                        _ if hover => theme::ON_ACCENT,
                        _ => color,
                    },
                    border: Border { radius: 6.0.into(), ..Default::default() },
                    ..Default::default()
                }
            })
    };
    let deletable = app.host_store.get(alias).is_some() && app.user_config_entry(alias).is_none();
    let col = column![
        item(tr("편집"), theme::TEXT, Some(Message::HostEdit(alias.to_string()))),
        item(tr("삭제"), theme::ERR_TX, deletable.then(|| Message::HostMenuDelete(alias.to_string()))),
    ]
    .spacing(2);
    container(col)
        .padding(4)
        .width(HOST_MENU_W)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::BG_2)),
            border: Border { color: theme::LINE_2, width: 1.0, radius: R_CONTROL.into() },
            shadow: iced::Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.45), offset: iced::Vector::new(0.0, 8.0), blur_radius: 24.0 },
            ..Default::default()
        })
        .into()
}

/// The filled part of a resource bar: `val` percent of the width in `color`.
/// A zero-width part is left out: iced lays out `FillPortion(0)` at the full width.
pub(crate) fn meter<'a, M: 'a, R: iced::advanced::Renderer + 'a>(val: u8, color: Color) -> iced::Element<'a, M, iced::Theme, R> {
    let filled = u16::from(val.min(100));
    row![]
        .push((filled > 0).then(|| {
            container(Space::new()).width(Length::FillPortion(filled)).height(6).style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border { radius: 3.0.into(), ..Default::default() },
                ..Default::default()
            })
        }))
        .push((filled < 100).then(|| Space::new().width(Length::FillPortion(100 - filled))))
        .into()
}

/// A load's colour: calm green, then blue, amber, and red when it is nearly full.
pub(crate) fn load_colour(v: u8) -> Color {
    match v {
        95.. => theme::ERR,
        85.. => theme::WARN,
        70.. => theme::INFO,
        _ => theme::OK,
    }
}

/// What CPU and memory are marked with.
pub(crate) const CPU_COLOUR: Color = theme::TEAL;
pub(crate) const MEM_COLOUR: Color = theme::PURPLE;


