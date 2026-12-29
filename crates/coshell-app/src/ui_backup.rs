//! Settings › Sync and backup: keep computers in step, make an encrypted backup, or restore one.

use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Length};

use crate::app::{BackupPage, CoShell, Message, SyncPage};
use crate::form::{field, group, hint, under};
use crate::i18n::{tf, tr};
use crate::theme;
use crate::ui::{Btn, El, btn, muted};

const LABEL_W: f32 = 120.0;
const FIELD_W: f32 = 320.0;
/// The list of servers scrolls beyond this.
const LIST_H: f32 = 132.0;
/// Servers named before the rest are only counted.
const NAMES: usize = 6;

fn password<'a>(value: &str, busy: bool, on_input: fn(String) -> Message, submit: Message) -> El<'a> {
    let input = crate::ui::field("", value).secure(true).width(FIELD_W);
    if busy { input.into() } else { input.on_input(on_input).on_submit(submit).into() }
}

fn problem<'a>(error: &Option<String>) -> Option<El<'a>> {
    error.as_ref().map(|e| text(e.clone()).size(theme::FS_S).color(theme::err_tx()).into())
}

/// Back, and the step's own button; neither while it is being done (`doing` says what).
fn actions<'a>(label: &'a str, go: Message, busy: bool, doing: &'a str) -> El<'a> {
    let buttons = row![btn(tr("뒤로"), Btn::Plain, (!busy).then_some(Message::BackupCancel)), btn(label, Btn::Primary, (!busy).then_some(go))].spacing(8).align_y(Alignment::Center);
    if busy { buttons.push(muted(doing)).into() } else { buttons.into() }
}

/// `web, db … 외 3개`
fn names(all: &[String]) -> String {
    let shown = all.iter().take(NAMES).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > NAMES { tf("{0} 외 {1}개", &[&shown, &(all.len() - NAMES)]) } else { shown }
}

fn warning<'a>(s: String) -> El<'a> {
    text(s).size(theme::FS_S).color(theme::warn()).into()
}

/// Sync over backup; while one of them is in the middle of something, only that.
pub fn page(app: &CoShell) -> El<'_> {
    match (&app.sync.page, &app.backup) {
        (SyncPage::Idle, BackupPage::Idle) => column![sync(app), backup(app)].spacing(24).into(),
        (SyncPage::Idle, _) => backup(app),
        _ => sync(app),
    }
}

fn ago(t: std::time::SystemTime) -> String {
    match t.elapsed().map_or(0, |d| d.as_secs()) {
        0..60 => tr("방금 전").into(),
        s @ 60..3600 => tf("{0}분 전", &[&(s / 60)]),
        s => tf("{0}시간 전", &[&(s / 3600)]),
    }
}

fn sync(app: &CoShell) -> El<'_> {
    let s = &app.sync;
    if let SyncPage::Code { folder, code, busy, error } = &s.page {
        let mut rows = vec![
            field(LABEL_W, tr("공유 폴더"), text(folder.display().to_string()).size(theme::FS_M).color(theme::text())),
            field(LABEL_W, tr("연결 코드"), password(code, *busy, Message::SyncCode, Message::SyncJoin)),
            hint(LABEL_W, FIELD_W, tr("이 폴더로 이미 동기화하는 컴퓨터가 있습니다. 그 컴퓨터의 설정 › 동기화 · 백업에서 연결 코드를 복사해 붙여넣으세요.")),
        ];
        rows.extend(problem(error).map(|e| under(LABEL_W, e)));
        let buttons = row![btn(tr("뒤로"), Btn::Plain, (!busy).then_some(Message::SyncCancel)), btn(tr("연결"), Btn::Primary, (!busy).then_some(Message::SyncJoin))].spacing(8).align_y(Alignment::Center);
        rows.push(under(LABEL_W, if *busy { buttons.push(muted(tr("확인하는 중…"))) } else { buttons }));
        return group(tr("동기화"), rows);
    }
    let Some(config) = &s.config else {
        let mut rows = vec![
                muted(tr("서버, 설정, AI 프로필과 저장된 비밀번호·키를 다른 컴퓨터와 자동으로 맞춥니다. iCloud Drive나 Dropbox처럼 컴퓨터끼리 공유되는 폴더를 고르세요. 모든 내용은 암호화되어 저장됩니다.")),
                btn(tr("동기화 켜기"), Btn::Primary, Some(Message::SyncTurnOn)),
        ];
        if s.keeps_code {
            rows.push(muted(tr("동기화가 남긴 백업(before-sync-…)은 백업 복구에서 연결 코드를 암호로 넣어 열 수 있습니다.")));
            rows.push(btn(tr("연결 코드 복사"), Btn::Plain, Some(Message::SyncCopyCode)));
        }
        return group(tr("동기화"), rows);
    };
    let state = match s.status.last {
        Some(t) => tf("컴퓨터 {0}대 · {1}에 맞춤", &[&s.status.computers, &ago(t)]),
        None => tr("아직 맞추지 않았습니다").into(),
    };
    let mut rows = vec![
        text(tf("켜짐 · {0}", &[&config.folder.display()])).size(theme::FS_M).color(theme::text()).into(),
        muted(state),
    ];
    rows.extend(problem(&s.status.error));
    rows.push(
        row![
            btn(tr("연결 코드 복사"), Btn::Primary, Some(Message::SyncCopyCode)),
            btn(tr("지금 동기화"), Btn::Plain, Some(Message::SyncNow)),
            btn(tr("동기화 끄기"), Btn::Plain, Some(Message::SyncOff)),
        ]
        .spacing(8)
        .into(),
    );
    rows.push(muted(tr("다른 컴퓨터에서 같은 폴더를 고르고 연결 코드를 한 번 붙여넣으면 이어집니다. 비밀번호가 든 파일을 여는 코드이니 다른 사람에게 보내지 마세요.")));
    group(tr("동기화"), rows)
}

fn backup(app: &CoShell) -> El<'_> {
    match &app.backup {
        BackupPage::Idle => group(
            tr("백업"),
            vec![
                muted(tr("서버, 설정, AI 프로필과 저장된 비밀번호·키를 암호화한 파일 하나로 만들어 다른 컴퓨터로 옮깁니다.")),
                row![btn(tr("백업 만들기"), Btn::Primary, Some(Message::BackupMake)), btn(tr("백업 복구"), Btn::Plain, Some(Message::BackupPick))].spacing(8).into(),
                muted(tr("암호를 잊으면 백업을 열 수 없습니다.")),
            ],
        ),
        BackupPage::Make { password: typed, again, busy, error } => {
            let mut rows = vec![
                field(LABEL_W, tr("백업 암호"), password(typed, *busy, Message::BackupPassword, Message::BackupSave)),
                field(LABEL_W, tr("한 번 더 입력"), password(again, *busy, Message::BackupAgain, Message::BackupSave)),
                hint(LABEL_W, FIELD_W, tf("{0}자 이상. 복구할 때 필요하며 CoShell은 이 암호를 저장하지 않습니다.", &[&crate::backup::MIN_PASSWORD])),
            ];
            rows.extend(problem(error).map(|e| under(LABEL_W, e)));
            rows.push(under(LABEL_W, actions(tr("저장할 위치 선택…"), Message::BackupSave, *busy, tr("백업하는 중…"))));
            group(tr("백업 만들기"), rows)
        }
        BackupPage::Open { file, password: typed, busy, error } => {
            let name = file.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let mut rows = vec![
                field(LABEL_W, tr("백업 파일"), text(name).size(theme::FS_M).color(theme::text())),
                field(LABEL_W, tr("백업 암호"), password(typed, *busy, Message::BackupPassword, Message::BackupOpen)),
            ];
            rows.extend(problem(error).map(|e| under(LABEL_W, e)));
            rows.push(under(LABEL_W, actions(tr("백업 열기"), Message::BackupOpen, *busy, tr("여는 중…"))));
            group(tr("백업 복구"), rows)
        }
        BackupPage::Confirm { summary, tunnels, busy, error, .. } => {
            let mut what = column![text(summary.counts()).size(theme::FS_M).color(theme::text())].spacing(8).width(Length::Fill);
            if !summary.replaced.is_empty() {
                what = what.push(warning(tf("이 컴퓨터의 서버 {0}개가 백업 내용으로 바뀝니다: {1}", &[&summary.replaced.len(), &names(&summary.replaced)])));
            }
            if !summary.connections.is_empty() {
                // Whole, however long: what is not shown here is not looked at anywhere.
                let list = column(summary.connections.iter().map(|c| text(c.clone()).size(theme::FS_S).color(theme::text_2()).into())).spacing(3).width(Length::Fill);
                what = what.push(muted(tr("추가되거나 바뀌는 서버가 접속하는 곳:"))).push(container(iced::widget::scrollable(list)).max_height(LIST_H));
            }
            if !summary.tunnels.is_empty() {
                what = what.push(warning(tr("접속하면 서버나 다른 컴퓨터가 이 컴퓨터를 거쳐 들어올 수 있는 터널이 있습니다. 직접 만든 것이 아니면 복구하지 마세요.").into()));
                for t in &summary.tunnels {
                    what = what.push(text(t.clone()).size(theme::FS_S).color(theme::text()));
                }
                let pick = iced::widget::checkbox(*tunnels).label(tr("이 터널도 복구")).size(theme::FS_L).text_size(theme::FS_S).style(crate::ui::check_style);
                what = what.push(if *busy { pick } else { pick.on_toggle(Message::BackupTunnels) });
                what = what.push(muted(tr("켜지 않으면 이 터널은 빼고 복구합니다. 여기 있던 터널이 새 주소로 이어지게 되는 서버는 바꾸지 않습니다.")));
            }
            if !summary.moved_profiles.is_empty() {
                what = what.push(warning(tf("AI 프로필의 서버 주소가 바뀝니다: {0}. 여기에 저장된 그 프로필의 API 키는 새 주소로 보내지 않도록 지웁니다.", &[&summary.moved_profiles.join(", ")])));
            }
            if !summary.replaced_keys.is_empty() {
                what = what.push(warning(tf("이 컴퓨터의 SSH 키 {0}개가 백업 내용으로 바뀝니다: {1}", &[&summary.replaced_keys.len(), &names(&summary.replaced_keys)])));
            }
            if !summary.unlisted.is_empty() {
                what = what.push(muted(tf("서버 {0}개는 다른 컴퓨터의 ~/.ssh/config 에 주소가 있어 이 컴퓨터의 목록에는 나타나지 않습니다: {1}", &[&summary.unlisted.len(), &names(&summary.unlisted)])));
            }
            what = what
                .push(muted(tr("글꼴, 색 같은 설정과 AI 프로필도 백업 내용으로 바뀝니다. 이 컴퓨터에만 있는 서버와 키는 그대로 둡니다.")))
                .push(muted(tr("복구하기 전에 지금 상태를 같은 암호로 ~/.config/coshell/backups 에 백업해 둡니다.")));
            let mut rows = vec![what.into(), Space::new().height(2).into()];
            rows.extend(problem(error));
            rows.push(actions(tr("복구"), Message::BackupApply, *busy, tr("복구하는 중…")));
            group(tr("복구할 내용"), rows)
        }
    }
}
