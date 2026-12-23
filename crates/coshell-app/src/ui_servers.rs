//! Server list page: hosts listed under their groups, a line each.

use crate::i18n::{tf, tr};
use coshell_ssh::DEFAULT_PORT;
use iced::widget::{Space, button, column, container, row, text};
use iced::{Alignment, Background, Border, Font, Length, Padding};

use crate::app::{CoShell, Message};
use crate::hosts::Env;
use crate::theme;
use crate::icons::{CHEVRON_LEFT, MORE, PLUS};
use crate::ui::{Btn, El, Size, icon_text_btn, mono, muted};

/// Widest the list gets: a line stays readable on a wide window.
const LIST_MAX_W: f32 = 1240.0;
const SEARCH_W: f32 = 280.0;
/// Group for hosts that live only in ~/.ssh/config.
const SSH_CONFIG_GROUP: &str = "~/.ssh/config";
const NO_GROUP: &str = "그룹 없음";
/// Not a group of the user's: the servers with a session open.
const CONNECTED: &str = "연결됨";

pub(crate) struct Card {
    pub alias: String,
    pub title: String,
    pub command: String,
    pub via: Option<String>,
    pub env: Env,
}

pub(crate) fn cards(app: &CoShell) -> Vec<(String, Vec<Card>)> {
    let mut groups: Vec<(String, Vec<Card>)> = app.groups().into_iter().map(|g| (g, Vec::new())).collect();
    for e in &app.hosts {
        let def = app.host_store.get(&e.alias);
        let own = def.is_some_and(|d| d.is_definition());
        let group = def
            .and_then(|d| d.group.clone())
            .unwrap_or_else(|| if own { NO_GROUP.into() } else { SSH_CONFIG_GROUP.into() });
        // Same shape as a real ssh command: no user part when none is configured.
        let user = e.user.as_deref().map(|u| format!("{u}@")).unwrap_or_default();
        let port = e.port.filter(|p| *p != DEFAULT_PORT).map(|p| format!(":{p}")).unwrap_or_default();
        let card = Card {
            alias: e.alias.clone(),
            title: app.display_of(&e.alias),
            command: format!("ssh {user}{}{port}", e.host()),
            via: e.proxy_jump.as_ref().map(|j| j.split(',').map(|a| app.display_of(a.trim())).collect::<Vec<_>>().join(" › ")),
            env: app.env_of(&e.alias),
        };
        if !app.host_matches(e, &app.host_filter) {
            continue;
        }
        match groups.iter_mut().find(|(g, _)| *g == group) {
            Some((_, v)) => v.push(card),
            None => groups.push((group, vec![card])),
        }
    }
    // Named groups first (store order), then ungrouped, then ~/.ssh/config.
    let rank = |g: &str| match g {
        NO_GROUP => 1,
        SSH_CONFIG_GROUP => 2,
        _ => 0,
    };
    groups.sort_by_key(|(g, _)| rank(g));
    groups.retain(|(_, v)| !v.is_empty());
    groups
}

/// The page's groups: the servers connected now first, whatever group they are in, then the
/// others in theirs.
pub(crate) fn board(app: &CoShell) -> Vec<(String, Vec<Card>)> {
    let live = |c: &Card| app.tabs.iter().any(|t| t.alias.as_ref() == Some(&c.alias) && !t.exited && matches!(t.phase, crate::app::Phase::Live(_)));
    let mut now = Vec::new();
    let mut groups = cards(app);
    for (_, list) in &mut groups {
        now.extend(list.extract_if(.., |c| live(c)));
    }
    groups.insert(0, (CONNECTED.into(), now));
    groups.retain(|(_, v)| !v.is_empty());
    groups
}

/// Reserve the same columns even when the environment or jump host is absent.
fn line(c: Card, size: f32, on_press: Message, trailing: El<'static>) -> El<'static> {
    let env = crate::ui_hosts::env_color(c.env);
    let content = row![
        text(c.title).size(size).font(crate::ui::MEDIUM).color(theme::text())
            .width(Length::FillPortion(3)).wrapping(text::Wrapping::WordOrGlyph),
        text(if env.is_some() { c.env.label() } else { "" }).size(theme::FS_XS).font(crate::ui::MEDIUM)
            .color(env.unwrap_or(theme::text_3())).width(64),
        text(c.command).size(theme::FS_S).font(crate::fonts::mono()).color(theme::slate_300())
            .width(Length::FillPortion(6)).wrapping(text::Wrapping::WordOrGlyph),
        text(c.via.map(|v| tf("{0} 경유", &[&v])).unwrap_or_default()).size(theme::FS_XS).color(theme::text_2())
            .width(Length::FillPortion(3)).wrapping(text::Wrapping::WordOrGlyph),
        trailing,
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    button(content)
        .width(Length::Fill)
        .padding(Padding { top: 9.0, right: 8.0, bottom: 9.0, left: 8.0 })
        .on_press(on_press)
        .style(crate::ui::row_style(false, crate::ui::R_ROW))
        .into()
}

/// Room inside a server's card, and what of it is left beside the ⋯.
const TILE_PAD: f32 = 14.0;
const TILE_PAD_MORE: f32 = 9.0;

/// A server as a card: who it is and the way in; connected, how it is doing under that.
/// `picked`: Enter opens it.
fn tile(app: &CoShell, c: Card, picked: bool) -> El<'_> {
    let tab = app.tabs.iter().find(|t| t.alias.as_deref() == Some(c.alias.as_str()) && !t.exited);
    let live = tab.filter(|t| matches!(t.phase, crate::app::Phase::Live(_)));
    let stats = live.and_then(|t| t.stats.as_ref());
    let hue = crate::ui_hosts::env_color(c.env);
    let icon = stats.and_then(|s| s.os.as_deref()).map_or(&crate::icons::DOCK_TERMINAL, crate::ui_term::system_icon);
    let badge = container(crate::icons::tinted(icon, 18.0, if live.is_some() { theme::text() } else { theme::text_2() })).center(36).style(move |_| container::Style {
        background: Some(Background::Color(theme::wash(0.07))),
        border: Border { radius: 9.0.into(), ..Default::default() },
        ..Default::default()
    });
    let mut name = row![crate::controls::found(&c.title, &app.host_filter, theme::FS_L, crate::ui::SEMIBOLD, theme::text())].spacing(8).align_y(Alignment::Center);
    if let Some(h) = hue {
        name = name.push(crate::ui::tag(c.env.label(), h));
    }
    // The way in goes beside the address, so every card has the same two lines.
    let via = c.via.as_ref().map(|v| text(tf("{0} 경유", &[v])).size(theme::FS_S).color(theme::text_3()).wrapping(text::Wrapping::None));
    let who = column![name, row![crate::controls::found(c.command.trim_start_matches("ssh "), &app.host_filter, theme::FS_S, crate::fonts::mono(), theme::text_2())].push(via).spacing(8)].spacing(3);
    let edit = crate::ui::icon_btn(&MORE, tr("편집"), Btn::Ghost, Size::S, Some(Message::HostEdit(c.alias.clone())));
    let mut head = row![badge, container(who).width(Length::Fill).clip(true)].spacing(10).align_y(Alignment::Center);
    // One on its way, or that failed, has its session already: the card leads there.
    if tab.is_none() {
        let icon = if picked { &crate::icons::RETURN } else { &crate::icons::PLUG };
        head = head.push(crate::ui::icon_btn(icon, tr("연결"), Btn::Plain, Size::M, Some(Message::HostConnect(c.alias.clone()))));
    }
    let head = head.push(edit);
    let foot: Option<El<'_>> = match (stats, live) {
        (Some(s), _) => Some({
            let mount = if s.disk_mount.is_empty() { "/" } else { s.disk_mount.as_str() };
            let ms = s.latency_ms.map(|ms| format!("{ms}ms")).unwrap_or_default();
            row![
                crate::ui_sidebar::ring("CPU", s.cpu),
                crate::ui_sidebar::ring("MEM", s.mem),
                crate::ui_sidebar::ring_owned(format!("DISK {mount}"), s.disk),
                Space::new().width(Length::Fill),
                row![crate::ui::dot(theme::ok(), 7.0), mono(ms, theme::FS_S, theme::text_2())].spacing(6).align_y(Alignment::Center),
            ]
            .spacing(16)
            .align_y(Alignment::Center)
            .into()
        }),
        (None, Some(_)) => Some(row![crate::ui::dot(theme::ok(), 7.0), muted(tr("연결됨"))].spacing(6).align_y(Alignment::Center).into()),
        (None, None) => tab.map(|t| {
            let (says, colour) = crate::ui::state_of(t);
            row![crate::ui::dot(colour, 7.0), muted(says)].spacing(6).align_y(Alignment::Center).into()
        }),
    };
    let press = tab.map_or(Message::HostConnect(c.alias.clone()), |t| Message::Activate(t.id));
    // The ⋯ keeps its own room round it: the card gives that back, so its dots end where the foot does.
    let foot = foot.map(|f| container(f).height(52).align_y(Alignment::End).padding(Padding::ZERO.right(TILE_PAD - TILE_PAD_MORE)));
    button(column![head].push(foot).spacing(12))
        .width(Length::Fill)
        .padding(Padding { right: TILE_PAD_MORE, ..Padding::new(TILE_PAD) })
        .on_press(press)
        .style(move |_, st| {
            let (ground, edge) = match st {
                button::Status::Hovered => (theme::raised_hover(), theme::line_2()),
                button::Status::Pressed => (theme::raised_press(), theme::line_2()),
                _ => (theme::card(), theme::line()),
            };
            let light = theme::is_light();
            button::Style {
                background: Some(Background::Color(if light && matches!(st, button::Status::Hovered) { theme::card() } else { ground })),
                text_color: theme::text(),
                border: Border { color: if picked { theme::focus() } else { edge }, width: if picked { 2.0 } else { 1.0 }, radius: crate::ui::R_CARD.into() },
                shadow: iced::Shadow { color: theme::alpha(iced::Color::BLACK, if light { 0.07 } else { 0.20 }), offset: iced::Vector::new(0.0, 2.0), blur_radius: if matches!(st, button::Status::Hovered) { 12.0 } else { 6.0 } },
                ..Default::default()
            }
        })
        .into()
}

/// A group's heading: its name and how many, over a hairline; `action` at the right.
fn heading<'a>(group: &str, count: usize, action: Option<El<'a>>) -> El<'a> {
    let mut head = row![text(tr(group).to_string()).size(theme::FS_S).font(Font { weight: iced::font::Weight::Semibold, ..crate::fonts::SANS }).color(theme::text_2()), mono(if count > 0 { count.to_string() } else { String::new() }, theme::FS_S, theme::text_3())]
        .spacing(8)
        .align_y(Alignment::Center)
        .height(26);
    if let Some(action) = action {
        head = head.push(Space::new().width(Length::Fill)).push(action);
    }
    head.into()
}

pub fn page(app: &CoShell) -> El<'_> {
    let total = app.hosts.len();
    let groups = board(app);
    let shown: usize = groups.iter().map(|(_, v)| v.len()).sum();
    let picked = app.picked_host();
    let header = row![
        text(tr("서버 관리")).size(theme::FS_XL).font(crate::ui::SEMIBOLD),
        muted(if app.host_filter.trim().is_empty() { tf("{0}개", &[&total]) } else { tf("{0}개 중 {1}개", &[&total, &shown]) }),
        Space::new().width(Length::Fill),
        container(crate::ui::search(tr("이름, 주소, 그룹 검색"), &app.host_filter, Some(crate::app::SERVERS_SEARCH_INPUT), Size::L, Message::HostFilter, Some(Message::HostPick), Some("⌘F"))).width(SEARCH_W),
        icon_text_btn(&PLUS, tr("새 서버"), Btn::Primary, Some(Message::HostNewIn(None))),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    // Opened over a session: the way back to it, first thing on the page.
    let back = app.active_tab().map(|t| {
        row![
            crate::ui::labelled(Some(&CHEVRON_LEFT), tr("터미널로 돌아가기"), Btn::Plain, Size::M, Some(Message::HostView)),
            crate::ui::kbd("Esc"),
            container(muted(t.display_name())).width(Length::Fill).height(16).clip(true),
        ]
        .spacing(10)
        .align_y(Alignment::Center)
    });
    let mut col = column![].push(back).push(header).spacing(24).max_width(LIST_MAX_W);
    if groups.is_empty() {
        let (says, then): (String, El<'_>) = if total == 0 {
            (tr("저장된 서버가 없습니다").into(), muted(tr("‘새 서버’를 눌러 추가하세요.")))
        } else {
            (tf("‘{0}’ 검색 결과가 없습니다", &[&app.host_filter.trim()]), crate::ui::btn(tr("검색 지우기"), Btn::Plain, Some(Message::HostFilter(String::new()))))
        };
        col = col.push(
            container(column![text(says).size(theme::FS_L), then].spacing(12).align_x(Alignment::Center))
            .center_x(Length::Fill)
            .padding(40),
        );
    }
    for (group, list) in groups {
        let addable = group != SSH_CONFIG_GROUP && group != CONNECTED;
        let target = (group != NO_GROUP).then(|| group.clone());
        let add = addable.then(|| crate::ui::labelled(Some(&PLUS), tr("추가"), Btn::Link, Size::S, Some(Message::HostNewIn(target))).into());
        let grid = iced::widget::grid(list.into_iter().map(|c| {
            let picked = picked.as_ref() == Some(&c.alias);
            tile(app, c, picked)
        })).fluid(360).spacing(12).height(Length::Shrink);
        col = col.push(column![heading(&group, 0, add), grid].spacing(10));
    }
    container(crate::ui::scroll(container(col).padding(Padding { top: 20.0, right: 24.0, bottom: 28.0, left: 24.0 })))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// The Servers page of the settings dialog: add, edit and delete (delete is in the editor).
pub fn manage(app: &CoShell) -> El<'_> {
    let header = row![
        crate::ui::search(tr("이름, 주소, 그룹 검색"), &app.host_filter, None, Size::L, Message::HostFilter, None, None),
        icon_text_btn(&PLUS, tr("새 서버"), Btn::Primary, Some(Message::HostNewIn(None))),
    ]
    .spacing(10)
    .align_y(Alignment::Center);

    let groups = cards(app);
    let mut list = column![].spacing(16);
    if groups.is_empty() {
        list = list.push(
            container(muted(if app.hosts.is_empty() { tr("저장된 서버가 없습니다") } else { tr("검색 결과가 없습니다") }))
                .center_x(Length::Fill)
                .padding(30),
        );
    }
    for (group, cards) in groups {
        let mut rows = column![heading(&group, cards.len(), None)].spacing(2);
        for c in cards {
            let edit = Message::HostEdit(c.alias.clone());
            rows = rows.push(line(c, 13.0, edit, text(tr("편집")).size(theme::FS_S).color(theme::text_2()).into()));
        }
        list = list.push(rows);
    }
    column![header, crate::ui::scroll(container(list).padding(Padding::ZERO.right(12.0))).height(Length::Fill)].spacing(12).height(Length::Fill).into()
}
