//! Server list page: hosts listed under their groups, a line each.

use crate::i18n::{tf, tr};
use coshell_ssh::DEFAULT_PORT;
use iced::widget::{Space, button, column, container, row, text, text_input};
use iced::{Alignment, Background, Border, Font, Length, Padding};

use crate::app::{CoShell, Message};
use crate::hosts::Env;
use crate::theme::{self, alpha};
use crate::icons::{MORE, PLUS};
use crate::ui::{Btn, El, btn_style, icon_text_btn, input_style, mono, muted};

/// Widest the list gets: a line stays readable on a wide window.
const LIST_MAX_W: f32 = 880.0;
/// The bar of its environment's colour at the start of a server's line.
const ENV_BAR: (f32, f32) = (3.0, 16.0);
/// Group for hosts that live only in ~/.ssh/config.
const SSH_CONFIG_GROUP: &str = "~/.ssh/config";
const NO_GROUP: &str = "그룹 없음";

pub(crate) struct Card {
    pub alias: String,
    pub title: String,
    pub command: String,
    pub via: Option<String>,
    pub env: Env,
}

pub(crate) fn cards(app: &CoShell) -> Vec<(String, Vec<Card>)> {
    let q = app.host_filter.trim().to_lowercase();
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
        let hay = format!("{} {} {} {group}", card.title, card.alias, card.command).to_lowercase();
        if !q.is_empty() && !hay.contains(&q) {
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

/// A server as a line of the list: a bar of its environment's colour, its name, how it is
/// reached, then `trailing`. `size` is its name's.
fn line(c: Card, size: f32, on_press: Message, trailing: El<'static>) -> El<'static> {
    let colour = crate::ui_hosts::env_color(c.env);
    let bar = container(Space::new()).width(ENV_BAR.0).height(ENV_BAR.1).style(move |_| container::Style {
        background: colour.map(Background::Color),
        border: Border { radius: crate::ui::R_PILL.into(), ..Default::default() },
        ..Default::default()
    });
    let mut content = row![bar, text(c.title).size(size).font(crate::ui::MEDIUM).color(theme::text()).wrapping(text::Wrapping::None)].spacing(10).align_y(Alignment::Center);
    if let Some(colour) = colour {
        content = content.push(text(c.env.label()).size(theme::FS_S).color(colour));
    }
    content = content.push(mono(c.command, theme::FS_S, theme::text_3()));
    if let Some(v) = c.via {
        content = content.push(text(format!("via {v}")).size(theme::FS_S).color(theme::text_3()).wrapping(text::Wrapping::None));
    }
    content = content.push(Space::new().width(Length::Fill)).push(trailing);
    button(content)
        .width(Length::Fill)
        .padding(Padding { top: 7.0, right: 8.0, bottom: 7.0, left: 0.0 })
        .on_press(on_press)
        .style(|_, status| button::Style {
            background: matches!(status, button::Status::Hovered | button::Status::Pressed).then_some(Background::Color(alpha(iced::Color::WHITE, 0.06))),
            text_color: theme::text(),
            border: Border { radius: crate::ui::R_CONTROL.into(), ..Default::default() },
            ..Default::default()
        })
        .into()
}

/// A group's heading: its name and how many, over a hairline; `action` at the right.
fn heading<'a>(group: &str, count: usize, action: Option<El<'a>>) -> El<'a> {
    let mut head = row![text(tr(group).to_string()).size(theme::FS_S).font(Font { weight: iced::font::Weight::Semibold, ..crate::fonts::SANS }).color(theme::text_2()), mono(count.to_string(), theme::FS_S, theme::text_3())]
        .spacing(8)
        .align_y(Alignment::Center)
        .height(26);
    if let Some(action) = action {
        head = head.push(Space::new().width(Length::Fill)).push(action);
    }
    column![head, crate::ui::rule(true)].spacing(4).into()
}

pub fn page(app: &CoShell) -> El<'_> {
    let total = app.hosts.len();
    let header = row![
        text(tr("서버")).size(theme::FS_XL),
        muted(tf("{0}개", &[&total])),
        Space::new().width(Length::Fill),
        text_input(tr("이름, 주소, 그룹 검색"), &app.host_filter)
            .on_input(Message::HostFilter)
            .size(theme::FS_M)
            .padding([6, 10])
            .width(260)
            .style(input_style),
        icon_text_btn(&PLUS, tr("새 서버"), Btn::Primary, Some(Message::HostNewIn(None))),
    ]
    .spacing(12)
    .align_y(Alignment::Center);

    let mut col = column![header].spacing(24).max_width(LIST_MAX_W);
    let groups = cards(app);
    if groups.is_empty() {
        col = col.push(
            container(
                column![
                    text(if total == 0 { tr("저장된 서버가 없습니다") } else { tr("검색 결과가 없습니다") }).size(theme::FS_L),
                    muted(tr("‘새 서버’를 눌러 추가하세요.")),
                ]
                .spacing(6)
                .align_x(Alignment::Center),
            )
            .center_x(Length::Fill)
            .padding(40),
        );
    }
    for (group, list) in groups {
        let addable = group != SSH_CONFIG_GROUP;
        let target = (group != NO_GROUP).then(|| group.clone());
        let add = addable.then(|| icon_text_btn(&PLUS, tr("추가"), Btn::Ghost, Some(Message::HostNewIn(target))));
        let mut rows = column![heading(&group, list.len(), add)].spacing(2);
        for c in list {
            // The line connects; its mark at the end opens the editor.
            let edit = button(crate::icons::tinted(&MORE, 14.0, theme::text_3())).padding([2, 6]).style(btn_style(Btn::Ghost)).on_press(Message::HostEdit(c.alias.clone()));
            let connect = Message::HostConnect(c.alias.clone());
            rows = rows.push(line(c, 13.5, connect, edit.into()));
        }
        col = col.push(rows);
    }
    container(crate::ui::scroll(container(col).padding(Padding { top: 20.0, right: 24.0, bottom: 28.0, left: 24.0 })))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(|_| container::Style { background: Some(Background::Color(theme::bg_0())), ..Default::default() })
        .into()
}

/// The Servers page of the settings dialog: add, edit and delete (delete is in the editor).
pub fn manage(app: &CoShell) -> El<'_> {
    let header = row![
        text_input(tr("이름, 주소, 그룹 검색"), &app.host_filter)
            .on_input(Message::HostFilter)
            .size(theme::FS_M)
            .padding([6, 10])
            .width(Length::Fill)
            .style(input_style),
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
