//! SSH keys: the settings page, the import dialog and the server editor's key picker.

use iced::widget::{Space, column, container, pick_list, row, text, text_editor, text_input};
use iced::{Alignment, Background, Border, Length, Padding};

use crate::app::{CoShell, HostField, KeyImport, Message};
use crate::i18n::{tf, tr};
use crate::icons::{CHECK, COPY, KEY, PLUS, TRASH};
use crate::keys::{SshKey, display_path, expand};
use crate::theme::{self, alpha};
use crate::ui::{Btn, El, R_CONTROL, btn, card_style, icon_btn, icon_text_btn, input_style, muted};

const IMPORT_W: f32 = 560.0;
const PRIVATE_H: f32 = 130.0;

/// A key as a line of the list: its name and note, what kind it is, where it is kept, then
/// what can be done with it.
fn key_line<'a>(app: &'a CoShell, k: &'a SshKey) -> El<'a> {
    let mut actions = row![].spacing(2).align_y(Alignment::Center);
    if let Some(p) = &k.info.public {
        actions = actions.push(icon_btn(&COPY, tr("공개 키 복사"), Btn::Ghost, Some(Message::KeyCopyPublic(p.clone()))));
    }
    if k.managed {
        actions = actions.push(if app.key_delete.as_deref() == Some(k.path.as_path()) {
            btn(tr("정말 삭제"), Btn::Danger, Some(Message::KeyDelete(k.path.clone())))
        } else {
            icon_btn(&TRASH, tr("삭제"), Btn::Ghost, Some(Message::KeyDeleteAsk(k.path.clone())))
        });
    }
    let mut line = row![crate::icons::tinted(&KEY, 14.0, theme::text_2()), text(k.name.clone()).size(theme::FS_M).font(crate::ui::MEDIUM).color(theme::text()).wrapping(text::Wrapping::None)].spacing(10).align_y(Alignment::Center);
    if let Some(n) = &k.note {
        line = line.push(text(n.clone()).size(theme::FS_S).color(theme::text_3()).wrapping(text::Wrapping::None));
    }
    line = line.push(Space::new().width(Length::Fill)).push(text(k.info.algorithm.clone()).size(theme::FS_S).font(crate::fonts::MONO).color(theme::text_2()));
    if k.info.encrypted {
        line = line.push(text(tr("암호")).size(theme::FS_S).color(theme::warn()));
    }
    // Where it is kept, in a column so the lines' ends agree.
    line = line.push(container(muted(if k.managed { "CoShell".to_string() } else { "~/.ssh".into() })).width(KEPT_W)).push(container(actions).width(ACTIONS_W).align_x(Alignment::End));
    column![container(line).padding([6, 0]).height(LINE_H).center_y(LINE_H), crate::ui::rule(true)].into()
}

/// A key's line, and its last two columns: where the key is kept, and its actions.
const LINE_H: f32 = 42.0;
const KEPT_W: f32 = 56.0;
const ACTIONS_W: f32 = 84.0;

/// Settings › SSH keys.
pub fn page(app: &CoShell) -> El<'_> {
    let header = row![
        text(tr("SSH 키")).size(theme::FS_M),
        muted(tf("{0}개", &[&app.keys.len()])),
        Space::new().width(Length::Fill),
        icon_text_btn(&PLUS, tr("키 가져오기"), Btn::Primary, Some(Message::KeyImportOpen)),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    let body: El<'_> = if app.keys.is_empty() {
        container(
            column![
                text(tr("저장된 키가 없습니다")).size(theme::FS_M),
                muted(tr("‘키 가져오기’로 서버 접속에 쓰는 개인 키를 추가하세요.")),
            ]
            .spacing(6)
            .align_x(Alignment::Center),
        )
        .center_x(Length::Fill)
        .padding(40)
        .into()
    } else {
        let lines: Vec<El<'_>> = std::iter::once(crate::ui::rule(true)).chain(app.keys.iter().map(|k| key_line(app, k))).collect();
        crate::ui::scroll(container(column(lines)).padding(Padding::ZERO.right(12.0)))
            .height(Length::Fill)
            .into()
    };
    column![header, muted(tr("~/.ssh 의 키와 CoShell에 저장한 키입니다. 서버 편집의 SSH 키 항목에서 골라 쓸 수 있습니다.")), body]
        .spacing(10)
        .height(Length::Fill)
        .into()
}

fn label<'a>(s: &'a str) -> El<'a> {
    text(s).size(theme::FS_S).color(theme::text_2()).into()
}

/// "Import key": name, private key (paste or file), derived public key, passphrase, note.
pub fn import_dialog(k: &KeyImport, composing: bool) -> El<'_> {
    let private = text_editor(&k.private)
        .placeholder(if composing { "" } else { tr("-----BEGIN OPENSSH PRIVATE KEY----- 로 시작하는 내용을 붙여 넣거나 파일을 선택하세요") })
        .on_action(Message::KeyImportPrivate)
        .font(crate::fonts::MONO)
        .size(theme::FS_S)
        .height(PRIVATE_H)
        .padding(10)
        .style(|_, st| text_editor::Style {
            background: Background::Color(theme::bg_0()),
            border: Border {
                color: if matches!(st, text_editor::Status::Focused { .. }) { alpha(theme::accent(), 0.7) } else { theme::line_2() },
                width: 1.0,
                radius: R_CONTROL.into(),
            },
            placeholder: theme::text_3(),
            value: theme::text(),
            selection: alpha(theme::accent(), 0.35),
        });
    let (status, public): (El<'_>, El<'_>) = match &k.info {
        Some(Ok(i)) => {
            let mut s = tf("{0} 키", &[&i.algorithm]);
            if i.encrypted {
                s.push_str(tr(" · 암호로 보호됨"));
            }
            (
                row![crate::icons::tinted(&CHECK, 12.0, theme::ok()), text(s).size(theme::FS_S).color(theme::ok())].spacing(6).align_y(Alignment::Center).into(),
                match &i.public {
                    Some(p) => container(text(p.clone()).size(theme::FS_S).font(crate::fonts::MONO).color(theme::text_2()))
                        .padding([8, 10])
                        .width(Length::Fill)
                        .style(|_| container::Style {
                            background: Some(Background::Color(theme::bg_2())),
                            border: Border { radius: R_CONTROL.into(), ..Default::default() },
                            ..Default::default()
                        })
                        .into(),
                    None => muted(tr("암호를 입력해야 공개 키를 볼 수 있는 형식입니다")),
                },
            )
        }
        Some(Err(e)) => (text(e.clone()).size(theme::FS_S).color(theme::err_tx()).into(), muted(tr("개인 키를 넣으면 자동으로 채워집니다"))),
        None => (Space::new().into(), muted(tr("개인 키를 넣으면 자동으로 채워집니다"))),
    };
    let ready = matches!(k.info, Some(Ok(_))) && !k.name.trim().is_empty();
    let mut col = column![
        row![crate::icons::tinted(&KEY, 16.0, theme::text_2()), text(tr("키 가져오기")).size(theme::FS_L)].spacing(8).align_y(Alignment::Center),
        Space::new().height(2),
        label(tr("이름")),
        text_input(tr("예: 회사 서버 키"), &k.name).on_input(Message::KeyImportName).size(theme::FS_M).padding([7, 10]).style(input_style),
        Space::new().height(2),
        row![label(tr("개인 키")), Space::new().width(Length::Fill), btn(tr("파일 선택…"), Btn::Plain, Some(Message::KeyImportBrowse))]
            .align_y(Alignment::Center),
        private,
        status,
        Space::new().height(2),
        label(tr("공개 키")),
        public,
        Space::new().height(2),
        label(tr("암호 (선택)")),
        text_input(tr("키에 암호가 있을 때만 입력"), k.passphrase.as_str())
            .on_input(Message::KeyImportPassphrase)
            .secure(true)
            .size(theme::FS_M)
            .padding([7, 10])
            .style(input_style),
        muted(tr("키체인에만 저장되고, 접속할 때 자동으로 쓰입니다. 비워 두면 접속할 때 물어봅니다.")),
        Space::new().height(2),
        label(tr("메모")),
        text_input(tr("예: 운영 서버 배포용"), &k.note).on_input(Message::KeyImportNote).size(theme::FS_M).padding([7, 10]).style(input_style),
    ]
    .spacing(6);
    if let Some(e) = &k.error {
        col = col.push(text(e.clone()).size(theme::FS_S).color(theme::err_tx()));
    }
    col = col.push(Space::new().height(6)).push(
        row![
            Space::new().width(Length::Fill),
            btn(tr("취소"), Btn::Ghost, Some(Message::KeyImportClose)),
            btn(tr("저장"), Btn::Primary, ready.then_some(Message::KeyImportSave)),
        ]
        .spacing(8),
    );
    container(crate::ui::scroll(col)).padding(20).width(IMPORT_W).style(card_style()).into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeyChoice {
    label: String,
    /// Stored in the host's IdentityFile; empty = automatic.
    value: String,
}
impl std::fmt::Display for KeyChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Options and the current one: automatic, every known key, or the configured path as is.
fn key_choices(app: &CoShell, current: Option<&str>) -> (Vec<KeyChoice>, KeyChoice) {
    let home = app.home();
    let auto = KeyChoice { label: tr("자동 (ssh-agent · 기본 키)").into(), value: String::new() };
    let mut choices = vec![auto.clone()];
    choices.extend(app.keys.iter().map(|k| KeyChoice {
        label: format!("{} · {}", k.name, k.info.algorithm),
        value: display_path(&k.path, home),
    }));
    let selected = match current {
        None => auto,
        Some(cur) => {
            let want = expand(cur, home);
            match app.keys.iter().position(|k| k.path == want) {
                Some(i) => choices[i + 1].clone(),
                None => {
                    let other = KeyChoice { label: tf("직접 지정: {0}", &[&cur]), value: cur.to_string() };
                    choices.push(other.clone());
                    other
                }
            }
        }
    };
    (choices, selected)
}

/// Label of the key the server editor shows as chosen.
#[cfg(test)]
pub(crate) fn chosen_key_label(app: &CoShell, current: Option<&str>) -> String {
    key_choices(app, current).1.label
}

/// Server editor: which key to log in with.
pub fn picker<'a>(app: &'a CoShell, current: Option<&'a str>) -> El<'a> {
    let (choices, selected) = key_choices(app, current);
    pick_list(choices, Some(selected), |c: KeyChoice| Message::HostField(HostField::Identity, c.value))
        .text_size(12)
        .padding([7, 10])
        .width(Length::Fill)
        .style(crate::ui::pick_style)
        .menu_style(crate::ui::menu_style)
        .into()
}
