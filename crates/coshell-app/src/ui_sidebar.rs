//! Left sidebar: servers grouped like a tree, snippets and the active
//! session card.

use crate::i18n::tr;
use iced::widget::{Space, button, column, container, mouse_area, row, svg, text};
use iced::{Alignment, Background, Border, Color, Length, Padding};

use crate::app::{CoShell, Message, Phase, SIDEBAR_SEARCH_INPUT, SidebarTab};
use crate::context_menu::ContextMenu;
use crate::hosts::Env;
use crate::icons::{CHEVRON_DOWN, DOCK_TERMINAL, PLUG, PLUS, UNPLUG};
use crate::theme::{self, alpha};
use crate::controls::{Btn, Size, menu_card, menu_item, row_style};
use crate::ui::{El, SEMIBOLD, fill, mono};

/// Width of a host's right-click menu.
const HOST_MENU_W: f32 = 140.0;
/// The connect / disconnect icon on the hovered host row.
pub const HOST_ACTION: &str = "sidebar-host-action";

/// Height of a line of the side panel's own lists.
const NAV_H: f32 = 30.0;

/// One place to go, by name: what it is, and how many there are.
fn nav_item<'a>(icon: &'static std::sync::LazyLock<iced::widget::svg::Handle>, label: &'a str, count: usize, on: bool, msg: Option<Message>) -> El<'a> {
    let off = msg.is_none() && !on;
    let ink = if off { alpha(theme::text_3(), 0.6) } else if on { theme::text() } else { theme::text_2() };
    let mut line = row![
        crate::icons::tinted(icon, 16.0, ink),
        text(label).size(theme::FS_M).font(crate::ui::MEDIUM).color(if off { ink } else { theme::text() }),
        Space::new().width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if count > 0 {
        line = line.push(mono(count.to_string(), theme::FS_XS, if on { theme::text() } else { theme::text_2() }));
    }
    // The current one goes nowhere when pressed, and is not greyed out for it.
    button(container(line).center_y(Length::Fill)).width(Length::Fill).height(NAV_H).padding([0, 10]).on_press_maybe(msg).style(row_style(on, crate::ui::R_ROW)).into()
}

fn nav(app: &CoShell) -> El<'_> {
    let home = app.host_view || app.tabs.is_empty();
    let chat = app.ask.as_ref().is_some_and(|(id, _)| Some(*id) == app.active);
    let ssh = app.active_tab().filter(|t| !t.is_local());
    column![
        nav_item(&PLUG, tr("서버 관리"), app.hosts.len(), home, (!home).then_some(Message::HostView)),
        nav_item(&crate::icons::CHAT, tr("AI 대화"), 0, chat && !home, (!app.tabs.is_empty()).then_some(Message::AskToggle)),
        nav_item(&crate::icons::TUNNEL, tr("터널"), ssh.map_or(0, |t| t.tunnels.len()), false, ssh.map(|_| Message::TunnelPanel)),
        nav_item(&crate::icons::KEY, tr("SSH 키"), app.keys.len(), false, Some(Message::SettingsKeys)),
    ]
    .spacing(2)
    .into()
}

/// The open sessions, listed while the server page is showing.
fn sessions(app: &CoShell) -> El<'_> {
    let mut col = column![container(text(tr("세션")).size(theme::FS_S).font(SEMIBOLD).color(theme::text_2())).padding(Padding { top: 10.0, right: 0.0, bottom: 4.0, left: 10.0 })].spacing(2);
    for t in &app.tabs {
        let line = row![container(crate::ui::dot(crate::ui::tab_color(t), 7.0)).center_x(16), text(t.display_name()).size(theme::FS_M).color(theme::text())].spacing(10).align_y(Alignment::Center);
        col = col.push(button(container(line).center_y(Length::Fill)).width(Length::Fill).height(NAV_H).padding([0, 10]).on_press(Message::Activate(t.id)).style(row_style(false, crate::ui::R_ROW)));
    }
    col.into()
}

/// The side panel: where to go, then the servers (or files) of the session, settings at the foot.
pub fn sidebar(app: &CoShell) -> El<'_> {
    let home = app.host_view || app.tabs.is_empty();
    let rest: El<'_> = if home {
        if app.tabs.is_empty() { Space::new().height(Length::Fill).into() } else { container(sessions(app)).padding([0, 10]).height(Length::Fill).into() }
    } else {
        panel(app)
    };
    // The list of servers runs under it: a line where it is cut off.
    let edge = (!home).then(|| container(crate::ui::rule(true)).padding([0, 10]));
    let foot = nav_item(&crate::icons::GRID, tr("설정"), 0, false, Some(Message::SettingsOpen));
    container(column![container(nav(app)).padding(Padding { top: 6.0, right: 10.0, bottom: 6.0, left: 10.0 }), rest].push(edge).push(container(foot).padding(Padding { top: 6.0, right: 10.0, bottom: 6.0, left: 10.0 })))
        .width(app.settings.sidebar_width)
        .height(Length::Fill)
        .style(fill(theme::sidebar()))
        .into()
}

/// What the side panel shows beside a session: every server, or the files of the one in front.
fn panel(app: &CoShell) -> El<'_> {
    let mut head = column![].spacing(8);
    // A local shell has no files to browse: nothing to choose between.
    if app.active_tab().is_some_and(|t| !t.is_local()) {
        let to = |tab: SidebarTab, label: &str| (label.to_string(), app.sidebar_tab == tab, Message::SidebarTab(tab));
        head = head.push(crate::controls::segmented([to(SidebarTab::Servers, tr("서버")), to(SidebarTab::Files, tr("파일"))], true));
    }
    let pad = |c| container(c).padding(Padding { top: 6.0, right: 10.0, bottom: 8.0, left: 10.0 });
    match app.sidebar_tab {
        // The file panel has its own path bar instead of the search field.
        SidebarTab::Files => column![pad(head), container(crate::ui_files::panel(app)).height(Length::Fill)].height(Length::Fill).into(),
        // The search field is always there, like Finder's.
        SidebarTab::Servers => {
            let head = head.push(
                row![
                    crate::ui::search(tr("이름, 주소, 그룹 검색"), &app.host_filter, Some(SIDEBAR_SEARCH_INPUT), Size::M, Message::HostFilter, Some(Message::HostPick), None),
                    crate::ui::icon_btn(&PLUS, tr("새 서버"), Btn::Ghost, Size::M, Some(Message::HostNewIn(None))),
                ]
                .spacing(4),
            );
            let list = crate::ui::scroll(container(servers(app)).padding(Padding { top: 0.0, right: 10.0, bottom: 8.0, left: 10.0 })).height(Length::Fill);
            column![pad(head), list].height(Length::Fill).into()
        }
    }
}

/// A group's chevron, `open` (0 → 1) of the way from pointing right to pointing down; -1 is up.
pub(crate) fn chevron<'a>(open: f32, color: Color) -> El<'a> {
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

/// Space between the servers of a group, and above and below a server's line: less for one
/// that is not connected, so a long list of them stays short.
const ROW_GAP: f32 = 3.0;
const ROW_PAD: f32 = 8.0;
const ROW_PAD_IDLE: f32 = 4.0;
/// Size of a server's dot and the room round it for the arc that runs while it connects.
const PULSE_BOX: f32 = 16.0;
const PULSE_DOT: f32 = 6.0;

/// A server that is being connected to: a dot with a short arc running round it.
struct Pulse {
    colour: Color,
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
        let start = self.t * 6.0;
        let arc = Path::new(|p| p.arc(Arc { center: c, radius: room - 1.0, start_angle: iced::Radians(start), end_angle: iced::Radians(start + 2.2) }));
        frame.stroke(&arc, Stroke::default().with_width(1.6).with_color(alpha(self.colour, 0.9)));
        frame.fill(&Path::circle(c, r), self.colour);
        vec![frame.into_geometry()]
    }
}

/// A server group's widget, found on screen by tests.
pub fn group_id(label: &str) -> String {
    format!("server-group-{label}")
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
        frame.stroke(&arc(1.0), line(theme::wash(0.1)));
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
pub(crate) fn ring<'a>(label: &'static str, value: u8) -> El<'a> {
    ring_owned(label.to_string(), value)
}

pub(crate) fn ring_owned<'a>(label: String, value: u8) -> El<'a> {
    let dial = iced::widget::stack![
        iced::widget::canvas(Ring { value }).width(RING_D).height(RING_D),
        container(text(format!("{value}%")).size(theme::FS_XS).font(crate::fonts::mono()).color(theme::text())).center(RING_D),
    ];
    column![dial, text(label).size(theme::FS_XS).font(crate::ui::MEDIUM).color(theme::text_2())].spacing(0).align_x(Alignment::Center).into()
}

/// Environments in the order the sidebar lists them, with their header colour.
fn env_groups() -> [(Env, &'static str, Color); 4] {
    [
        (Env::Prod, tr("운영"), theme::env_prod()),
        (Env::Stage, tr("스테이징"), theme::env_stage()),
        (Env::Dev, tr("개발"), theme::env_dev()),
        (Env::None, tr("기타"), theme::text_2()),
    ]
}

/// Whether `tab`'s load is on screen as rings on its row in the server list, so the status bar
/// need not repeat it: the list is open, unfiltered, the row's group is not folded, and the
/// row is this tab's (the first open for its server) with a live reading.
pub(crate) fn shows_load(app: &CoShell, tab: &crate::app::Tab) -> bool {
    let live = !tab.exited && matches!(tab.phase, Phase::Live(_)) && tab.stats.is_some();
    let rows_tab = app.tabs.iter().find(|t| t.alias.is_some() && t.alias == tab.alias).is_some_and(|t| t.id == tab.id);
    let listed = live && rows_tab && app.settings.sidebar_open && app.sidebar_tab == SidebarTab::Servers && app.host_filter.trim().is_empty();
    let Some(alias) = tab.alias.as_deref().filter(|a| listed && app.hosts.iter().any(|e| e.alias == *a)) else { return false };
    let env = app.env_of(alias);
    env_groups().into_iter().any(|(e, label, _)| e == env && !app.collapsed_groups.iter().any(|k| k == label))
}

/// The servers a search finds (all of them without one), under their environments.
pub(crate) fn listed(app: &CoShell) -> Vec<(&'static str, Color, Vec<&coshell_ssh::config::HostEntry>)> {
    let of = |env| app.hosts.iter().filter(|e| app.env_of(&e.alias) == env && app.host_matches(e, &app.host_filter)).collect::<Vec<_>>();
    env_groups().into_iter().map(|(env, label, color)| (label, color, of(env))).filter(|(.., found)| !found.is_empty()).collect()
}

/// Hosts grouped by environment; a row opens the server (or switches to its open tab).
fn servers(app: &CoShell) -> El<'_> {
    let searching = !app.host_filter.trim().is_empty();
    let picked = app.picked_host();
    let active_alias = app.active_tab().filter(|_| !app.host_view).and_then(|t| t.alias.clone());
    let mut col = column![].spacing(12);
    let mut any = false;
    // Rows on screen so far, for their turn in the entrance.
    let mut shown_rows = 0;
    for (label, color, items) in listed(app) {
        any = true;
        let key = label.to_string();
        // What a search found shows even in a folded group.
        let collapsed = !searching && app.collapsed_groups.contains(&key);
        // A group's heading: its mark and name, how many, and a fold. Its servers are listed under it.
        let header = button(
            row![
                crate::ui::dot(color, 6.0),
                text(label).size(theme::FS_S).font(SEMIBOLD).color(theme::text_2()),
                Space::new().width(Length::Fill),
                text(items.len().to_string()).size(theme::FS_S).color(theme::text_2()),
                chevron(app.group_folding(&key).unwrap_or(if collapsed { 0.0 } else { 1.0 }), theme::text_2()),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([5, 8])
        .on_press(Message::GroupToggle(key.clone()))
        .style(row_style(false, crate::ui::R_ROW));
        // Folding open or shut, the rows show while they move.
        let folding = app.group_folding(&key);
        let mut rows = column![].spacing(ROW_GAP);
        if !collapsed || folding.is_some() {
            for e in items {
                let alias = e.alias.clone();
                let open_tab = app.tabs.iter().find(|t| t.alias.as_deref() == Some(alias.as_str()));
                let active = active_alias.as_deref() == Some(alias.as_str());
                let menu_open = app.host_menu.as_deref() == Some(alias.as_str());
                let pick = picked.as_ref() == Some(&alias);
                let hovered = app.host_hover.as_deref() == Some(alias.as_str());
                // Connecting takes the plug icon, so a stray click on the row does nothing.
                let msg = open_tab.map(|t| Message::Activate(t.id));
                let link = match open_tab {
                    Some(t) if !t.exited && matches!(t.phase, Phase::Live(_)) => Link::On,
                    Some(t) if !t.exited && matches!(t.phase, Phase::Connecting) => Link::Connecting,
                    _ => Link::Off,
                };
                let on = link == Link::On;
                // Not connected: the same line, its mark and its name a step quieter.
                let idle = link == Link::Off && !active;
                let stats = open_tab.and_then(|t| t.stats.as_ref()).filter(|_| on);
                // What it runs, once it has said so; a terminal until then.
                let icon = stats.and_then(|s| s.os.as_deref()).map_or(&DOCK_TERMINAL, crate::ui_term::system_icon);
                let tile = container(crate::icons::tinted(icon, 14.0, if on { theme::text() } else { theme::text_3() })).center(TILE).style(move |_| container::Style {
                    background: Some(Background::Color(theme::wash(if on { 0.10 } else { 0.05 }))),
                    border: Border { radius: theme::R_L.into(), ..Default::default() },
                    ..Default::default()
                });
                let names = column![
                    // A name is prose (often Korean): the interface's face. The address under it is data.
                    crate::controls::found(&app.display_of(&alias), &app.host_filter, theme::FS_M, crate::ui::MEDIUM, if idle { theme::slate_300() } else { theme::text() }),
                    crate::controls::found(e.host(), &app.host_filter, theme::FS_XS, crate::fonts::mono(), theme::text_2()),
                ]
                .spacing(1);
                let mut line = row![tile, container(names).width(Length::Fill).clip(true)].spacing(10).align_y(Alignment::Center);
                // One mark at the end of the line says how the connection is; under the pointer it
                // gives way to what can be done about it.
                line = line.push(match (hovered || menu_open, link, stats.and_then(|s| s.latency_ms)) {
                    (false, Link::On, Some(ms)) => El::from(
                        row![crate::ui::dot(theme::ok(), 6.0), text(format!("{ms}ms")).size(theme::FS_XS).font(crate::fonts::mono()).color(if ms < 150 { theme::text_2() } else { theme::warn() }).wrapping(text::Wrapping::None)]
                            .spacing(6)
                            .height(24)
                            .align_y(Alignment::Center),
                    ),
                    (false, Link::On, None) => container(crate::ui::dot(theme::ok(), 6.0)).center(24).into(),
                    (_, Link::Connecting, _) => container(iced::widget::canvas(Pulse { colour: theme::info(), t: crate::motion::seconds() }).width(PULSE_BOX).height(PULSE_BOX)).center(24).into(),
                    (false, Link::Off, _) if open_tab.is_none() => Space::new().width(24).height(24).into(),
                    (hot, ..) => link_icon(open_tab, &alias, hot),
                });
                let pad_y = if idle { ROW_PAD_IDLE } else { ROW_PAD };
                // Connected: its load as rings under its name, like gauges on a desk.
                let line: El<'_> = match stats {
                    Some(s) => {
                        let mount = if s.disk_mount.is_empty() { "/" } else { s.disk_mount.as_str() };
                        let rings = row![ring("CPU", s.cpu), ring("MEM", s.mem), ring_owned(format!("DISK {mount}"), s.disk)].spacing(RING_GAP).align_y(Alignment::Center);
                        column![line, row![Space::new().width(TILE + 10.0), rings]].spacing(8).into()
                    }
                    None => line.into(),
                };
                let row_btn = button(line).width(Length::Fill).padding([pad_y, 8.0]).on_press_maybe(msg).style(move |t, st| {
                        // The pointer over the action at the row's end is still over the row.
                        let st = if (hovered || menu_open || pick) && !matches!(st, button::Status::Pressed) { button::Status::Hovered } else { st };
                        row_style(active, crate::ui::R_ROW)(t, st)
                    });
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
        let mut widget = column![header].spacing(2);
        if !collapsed || folding.is_some() {
            widget = widget.push(rows);
        }
        let widget = container(widget).id(iced::widget::Id::from(group_id(label))).width(Length::Fill);
        col = col.push(widget);
    }
    if !any {
        let none = if app.hosts.is_empty() { tr("저장된 서버가 없습니다") } else { tr("검색 결과가 없습니다") };
        return container(text(none).size(theme::FS_S).color(theme::text_2())).center_x(Length::Fill).padding([32, 0]).into();
    }
    col.into()
}

/// The host's connection at a glance: a plug in its socket while connected (coloured like its
/// tab's dot), pulled apart otherwise. Hovered, it turns into the action: unplug to disconnect
/// (which asks first), plug to connect or reconnect.
fn link_icon<'a>(open_tab: Option<&crate::app::Tab>, alias: &str, hovered: bool) -> El<'a> {
    let live = open_tab.is_some_and(|t| matches!(t.phase, Phase::Live(_)) && !t.exited);
    let action = match open_tab {
        Some(t) if live => Some((&UNPLUG, tr("연결 해제"), Message::Close(t.id), theme::err_tx())),
        Some(t) if matches!(t.phase, Phase::Connecting) => None,
        Some(t) => Some((&PLUG, tr("다시 연결"), Message::Retry(t.id), theme::ok())),
        None => Some((&PLUG, tr("연결"), Message::HostConnect(alias.to_string()), theme::ok())),
    };
    let Some((icon, label, msg, color)) = action.filter(|_| hovered) else {
        let icon = if live { &PLUG } else { &UNPLUG };
        let color = open_tab.map_or(theme::text_3(), crate::ui::tab_color);
        return container(crate::icons::tinted(icon, 14.0, color)).center(24).into();
    };
    let fg = color;
    let b = crate::ui::tint_btn(container(crate::icons::tinted(icon, 14.0, fg)).center(24), fg, 24.0, msg).padding(0);
    container(crate::ui::tip(b, label, iced::widget::tooltip::Position::Right)).id(HOST_ACTION).into()
}

/// 편집 / 삭제 for a sidebar host. Only servers saved here can be deleted
/// (not ones from ~/.ssh/config).
fn host_menu<'a>(app: &CoShell, alias: &str) -> El<'a> {
    let deletable = app.host_store.get(alias).is_some() && app.user_config_entry(alias).is_none();
    menu_card(
        HOST_MENU_W,
        [
            menu_item(tr("편집"), theme::text(), Some(Message::HostEdit(alias.to_string()))),
            menu_item(tr("삭제"), theme::err_tx(), deletable.then(|| Message::HostMenuDelete(alias.to_string()))),
        ],
    )
}

/// The filled part of a resource bar: `val` percent of the width in `color`.
/// A zero-width part is left out: iced lays out `FillPortion(0)` at the full width.
pub(crate) fn meter<'a, M: 'a, R: iced::advanced::Renderer + 'a>(val: u8, color: Color) -> iced::Element<'a, M, iced::Theme, R> {
    let filled = u16::from(val.min(100));
    row![]
        .push((filled > 0).then(|| {
            container(Space::new()).width(Length::FillPortion(filled)).height(6).style(move |_| container::Style {
                background: Some(Background::Color(color)),
                border: Border { radius: theme::R_S.into(), ..Default::default() },
                ..Default::default()
            })
        }))
        .push((filled < 100).then(|| Space::new().width(Length::FillPortion(100 - filled))))
        .into()
}

/// A load's colour: quiet grey while there is room, amber when it is nearly full, red at the end.
pub(crate) fn load_colour(v: u8) -> Color {
    match v {
        95.. => theme::err(),
        85.. => theme::warn(),
        _ => theme::ok(),
    }
}
