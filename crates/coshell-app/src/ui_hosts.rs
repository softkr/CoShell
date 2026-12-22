//! Host editor and the production attach confirmation.

use crate::i18n::{tf, tr};
use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Color, Length, Padding};

use crate::ai::Attachment;
use crate::app::{CoShell, HostEditor, HostField, HostTab, Message};
use crate::hosts::Env;
use crate::theme;
use crate::icons::{ARROW_DOWN, MINUS, PLUS};
use crate::ui::{Btn, El, btn, card_style, icon_text_btn, mono, muted};

const EDITOR_W: f32 = 620.0;
/// Height of the form; longer content scrolls so the buttons stay put.
const EDITOR_BODY_H: f32 = 540.0;
const PREVIEW_H: f32 = 300.0;
/// Width of the + / − buttons beside each hop, so the arrows line up under the pickers.
const HOP_BTNS_W: f32 = 64.0;
/// The form's label column.
const LABEL_W: f32 = 84.0;
const PORT_W: f32 = 100.0;
const ENV_W: f32 = 180.0;

/// A server offered as a jump hop: shown by its name, stored by its alias.
#[derive(Clone, Debug, PartialEq, Eq)]
struct JumpChoice {
    alias: String,
    label: String,
}

impl std::fmt::Display for JumpChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

pub fn env_color(env: Env) -> Option<Color> {
    theme::env(env)
}

/// Small coloured "운영" / "스테이징" / "개발" tag.
pub fn env_tag<'a>(env: Env) -> El<'a> {
    let Some(c) = env_color(env) else { return Space::new().into() };
    crate::ui::tag(env.label(), c).into()
}

/// A text field of the server, without its label.
fn input<'a>(placeholder: &'a str, value: &'a str, f: HostField) -> iced::widget::TextInput<'a, Message> {
    // Addresses, user names and ports are typed as code; words in the text face.
    let code = matches!(f, HostField::HostName | HostField::User | HostField::Port | HostField::Identity);
    let input = if code { crate::controls::code_field(placeholder, value) } else { crate::ui::field(placeholder, value) };
    input.on_input(move |v| Message::HostField(f, v)).on_submit(Message::HostSave(false))
}

/// A labelled text field: one row of the form.
fn field<'a>(label: &'a str, placeholder: &'a str, value: &'a str, f: HostField) -> El<'a> {
    crate::form::field(LABEL_W, label, input(placeholder, value, f))
}

/// An explanation under a field.
fn note<'a>(s: impl Into<String>) -> El<'a> {
    crate::form::under(LABEL_W, muted(s))
}

/// Saved in the OS keychain only; the value is never shown again.
fn password_field(ed: &HostEditor) -> El<'_> {
    let saved = ed.saved_password.is_some() && !ed.forget_password;
    let placeholder = if saved { tr("저장됨 · 바꾸려면 새 비밀번호 입력") } else { tr("비워 두면 접속할 때 물어봅니다") };
    let input = crate::ui::field(placeholder, ed.password.as_str())
        .on_input(|v| Message::HostField(HostField::Password, v))
        .on_submit(Message::HostSave(false))
        .secure(true);
    let mut line = row![input].spacing(8).align_y(Alignment::Center);
    if saved {
        line = line.push(btn(tr("저장된 비밀번호 삭제"), Btn::Ghost, Some(Message::HostForgetPassword)));
    }
    let about = if ed.forget_password && ed.saved_password.is_some() {
        tr("저장하면 키체인에서 비밀번호를 지웁니다.")
    } else {
        tr("키체인에만 저장되고 설정 파일에는 남지 않습니다.")
    };
    column![crate::form::field(LABEL_W, tr("비밀번호"), line), note(about)].spacing(4).into()
}

fn hop_btn<'a>(icon: &std::sync::LazyLock<iced::widget::svg::Handle>, msg: Option<Message>) -> El<'a> {
    crate::ui::icon_face(icon, Btn::Ghost, crate::ui::Size::M, msg).into()
}

fn down_arrow<'a>() -> El<'a> {
    row![container(crate::icons::tinted(&ARROW_DOWN, 12.0, theme::text_3())).center_x(Length::Fill), Space::new().width(HOP_BTNS_W)].into()
}

/// Jump servers in order (first hop on top), ending at the server being edited.
fn jump_chain<'a>(app: &'a CoShell, ed: &'a HostEditor) -> El<'a> {
    let d = &ed.def;
    let labels: Vec<(String, String)> =
        app.hosts.iter().filter(|h| h.alias != d.alias).map(|h| (h.alias.clone(), app.display_of(&h.alias))).collect();
    // Two servers may share a name; the alias tells them apart.
    let choice = |alias: &str| {
        let label = app.display_of(alias);
        let shared = labels.iter().filter(|(_, l)| *l == label).count() > 1;
        JumpChoice { alias: alias.to_string(), label: if shared { format!("{label} ({alias})") } else { label } }
    };
    let options: Vec<JumpChoice> = labels.iter().map(|(a, _)| choice(a)).collect();

    let mut chain = column![].spacing(4);
    // No jumps yet: one empty picker, picking a server starts the chain.
    let slots = ed.jumps.len().max(1);
    for i in 0..slots {
        let picked = ed.jumps.get(i).filter(|j| !j.is_empty());
        let placeholder = if ed.jumps.is_empty() { tr("사용 안 함") } else { tr("서버 선택") };
        let picker = crate::controls::picker(options.clone(), picked.map(|a| choice(a)), move |c: JumpChoice| Message::HostJumpPick(i, c.alias))
            .placeholder(placeholder)
            .width(Length::Fill);
        let buttons = row![
            hop_btn(&PLUS, picked.is_some().then_some(Message::HostJumpAdd(i))),
            hop_btn(&MINUS, (i < ed.jumps.len()).then_some(Message::HostJumpRemove(i))),
        ]
        .spacing(8)
        .width(HOP_BTNS_W);
        if i > 0 {
            chain = chain.push(down_arrow());
        }
        chain = chain.push(row![picker, buttons].spacing(8).align_y(Alignment::Center));
    }
    if !ed.jumps.is_empty() {
        let target = d.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(tr("이 서버"));
        chain = chain.push(down_arrow()).push(row![
            container(text(target).size(theme::FS_S).color(theme::text())).center_x(Length::Fill),
            Space::new().width(HOP_BTNS_W)
        ]);
    }
    chain.into()
}

/// The extras, one part at a time; jump and tunnel say how many they hold.
fn tab_bar(ed: &HostEditor) -> El<'_> {
    let count = |n: usize, label: &str| if n > 0 { format!("{label} {n}") } else { label.to_string() };
    let tabs = [
        (HostTab::Jump, count(ed.jumps.iter().filter(|j| !j.is_empty()).count(), tr("경유 서버"))),
        (HostTab::Tunnels, count(ed.def.forwards.len(), tr("터널"))),
    ]
    .map(|(t, label)| (label, ed.tab == t, Message::HostTab(t)));
    crate::controls::segmented(tabs, true)
}

/// What every server needs: name, group, environment, address, password and key.
fn basic_fields<'a>(app: &'a CoShell, ed: &'a HostEditor) -> El<'a> {
    let d = &ed.def;
    let mut col = column![
        field(tr("이름"), tr("예: 웹 서버"), d.name.as_deref().unwrap_or(""), HostField::Name),
        field(tr("그룹"), tr("예: 회사"), d.group.as_deref().unwrap_or(""), HostField::Group),
    ]
    .spacing(10);
    let groups = app.groups();
    if !groups.is_empty() {
        let chips = groups.into_iter().map(|g| {
            let on = d.group.as_deref() == Some(g.as_str());
            crate::controls::choice(g.clone(), on, Message::HostGroupPick(g))
        });
        col = col.push(crate::form::under(LABEL_W, row![muted(tr("기존 그룹"))].extend(chips).spacing(6).align_y(Alignment::Center).wrap()));
    }

    col = col.push(crate::form::field(LABEL_W, tr("환경"), crate::form::dropdown(&Env::ALL, d.env, Env::label, Message::HostEnv, ENV_W)));
    if d.env == Env::Prod {
        col = col.push(note(tr("운영 서버는 탭에 '운영' 표시가 붙고, 변경 명령은 한 번 더 눌러야 실행되며, AI에 터미널 출력을 보내기 전에 확인합니다.")));
    }

    if let Some(e) = &ed.external {
        let user = e.user.as_deref().map(|u| format!("{u}@")).unwrap_or_default();
        let port = e.port.map(|p| format!(":{p}")).unwrap_or_default();
        let via = e.proxy_jump.as_deref().map(|j| format!("   {}", tf("{0} 경유", &[&j]))).unwrap_or_default();
        col = col
            .push(
                container(
                    column![
                        mono(format!("{user}{}{port}{via}", e.host()), theme::FS_S, theme::text()),
                        muted(tr("~/.ssh/config에 있는 서버입니다. 접속 정보는 그 파일에서 바꾸고, 여기서는 이름·그룹·환경만 정합니다.")),
                    ]
                    .spacing(4),
                )
                .padding(10)
                .width(Length::Fill)
                .style(crate::controls::inset),
            )
            .push(password_field(ed));
        return col.into();
    }
    col.push(field(tr("주소"), tr("IP 또는 도메인"), d.hostname.as_deref().unwrap_or(""), HostField::HostName))
        .push(field(tr("사용자"), tr("예: ubuntu"), d.user.as_deref().unwrap_or(""), HostField::User))
        .push(crate::form::field(LABEL_W, tr("포트"), input("22", &ed.port, HostField::Port).width(PORT_W)))
        .push(password_field(ed))
        .push(column![crate::form::field(LABEL_W, tr("SSH 키"), crate::ui_keys::picker(app, d.identity_file.as_deref())), note(tr("설정 › SSH 키에서 키를 가져올 수 있습니다"))].spacing(4))
        .into()
}

/// Auto tunnels: the saved ones, then the builder.
fn tunnels_tab(ed: &HostEditor) -> El<'_> {
    let d = &ed.def;
    let mut fw = column![
        text(tr("자동 터널")).size(theme::FS_S).color(theme::text_2()),
        muted(tr("접속하면 바로 열립니다. 접속 중에 상태바의 ‘터널’에서 추가할 수도 있습니다.")),
    ]
    .spacing(4);
    for (i, f) in d.forwards.iter().enumerate() {
        // Stored as `L:bind:port:host:port`; shown in words.
        let (kind, desc) = match crate::hosts::parse_forward(f) {
            Ok(spec) => crate::ui_tunnel::describe_spec(&spec, None),
            Err(_) => ("", f.clone()),
        };
        let line = row![
            text(kind).size(theme::FS_S).font(crate::ui::MEDIUM).color(theme::text_2()),
            mono(desc, theme::FS_S, theme::text()),
            Space::new().width(Length::Fill),
            crate::ui::close_btn(Message::HostForwardRemove(i)),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        fw = fw.push(column![container(line).padding([5, 0]), crate::ui::rule(true)]);
    }
    let ready = crate::app::form_spec(&ed.tunnel).is_ok();
    fw = fw.push(Space::new().height(4)).push(crate::ui_tunnel::builder(&ed.tunnel)).push(row![Space::new().width(Length::Fill), icon_text_btn(&PLUS, tr("터널 추가"), Btn::Plain, ready.then_some(Message::TunnelAdd))]);
    fw.into()
}

pub fn editor<'a>(app: &'a CoShell, ed: &'a HostEditor) -> El<'a> {
    let title = match &ed.original {
        Some(a) => tf("서버 편집 · {0}", &[&app.display_of(a)]),
        None => tr("새 서버").into(),
    };
    // Connection fields stay in view; only the optional extras sit behind tabs.
    let mut body = column![basic_fields(app, ed)].spacing(12);
    // ~/.ssh/config servers have no extras here.
    if ed.external.is_none() {
        body = body.push(tab_bar(ed)).push(match ed.tab {
            HostTab::Jump => jump_chain(app, ed),
            HostTab::Tunnels => tunnels_tab(ed),
        });
    }
    let body = container(crate::ui::scroll(container(body).padding(Padding::ZERO.right(12.0))));
    // Fixed height: switching tabs does not resize the dialog.
    let body = if ed.external.is_none() { body.height(EDITOR_BODY_H) } else { body.max_height(EDITOR_BODY_H) };
    let mut col = column![body].spacing(12);
    if let Some(e) = &ed.error {
        col = col.push(text(e.clone()).size(theme::FS_S).color(theme::err_tx()));
    }
    let delete_label = if ed.external.is_some() { tr("표시 설정 지우기") } else { tr("서버 삭제") };
    let can_delete = ed.original.as_deref().is_some_and(|a| app.host_store.get(a).is_some());
    col = col.push(Space::new().height(4)).push(
        row![
            // A server not saved yet has nothing to delete.
            if !can_delete {
                El::from(Space::new())
            } else if ed.confirm_delete {
                btn(tr("정말 삭제"), Btn::Danger, Some(Message::HostDelete))
            } else {
                btn(delete_label, Btn::Ghost, Some(Message::HostDeleteAsk))
            },
            Space::new().width(Length::Fill),
            btn(tr("취소"), Btn::Plain, Some(Message::HostEditorClose)),
            btn(tr("저장"), Btn::Primary, Some(Message::HostSave(false))),
        ]
        .spacing(8),
    );
    container(column![crate::form::title_bar(title), container(col).padding(18)]).padding(1).width(EDITOR_W).style(card_style()).into()
}

pub fn attach_confirm<'a>(app: &'a CoShell, tab_name: &'a str, a: &'a Attachment) -> El<'a> {
    let p = app.ai.active();
    let host = p.base_url.split("://").nth(1).unwrap_or(&p.base_url).split('/').next().unwrap_or_default().to_string();
    container(
        column![
            row![crate::icons::tinted(&crate::icons::SHIELD_CHECK, 18.0, theme::text_2()), text(tr("AI로 보낼 내용 확인")).size(theme::FS_L).font(crate::ui::SEMIBOLD), Space::new().width(Length::Fill), env_tag(Env::Prod)]
                .spacing(8)
                .align_y(Alignment::Center),
            container(
                text(tf("운영 서버({0})의 터미널 출력입니다. 아래 내용이 {1} ({2})로 전송됩니다.", &[&tab_name, &p.name, &host]))
                    .size(theme::FS_S)
                    .color(theme::warn())
            )
            .padding([8, 11])
            .width(Length::Fill)
            .style(crate::ui::notice(theme::warn())),
            muted(tf("{0} · 마스킹 {1}건", &[&a.label, &a.secrets])),
            container(crate::ui::scroll(container(mono(a.masked.clone(), theme::FS_S, theme::text())).padding(10)).height(PREVIEW_H))
                .width(Length::Fill)
                .style(crate::controls::inset),
            row![
                Space::new().width(Length::Fill),
                btn(tr("취소"), Btn::Plain, Some(Message::AttachCancel)),
                btn(tr("첨부"), Btn::Primary, Some(Message::AttachConfirm)),
            ]
            .spacing(8),
        ]
        .spacing(10),
    )
    .padding(18)
    .width(EDITOR_W)
    .style(card_style()).into()
}
