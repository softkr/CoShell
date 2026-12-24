//! Settings › Backup: make an encrypted backup, or restore one.

use iced::widget::{Space, column, row, text};
use iced::{Alignment, Length};

use crate::app::{BackupPage, CoShell, Message};
use crate::form::{field, group, hint, under};
use crate::i18n::{tf, tr};
use crate::theme;
use crate::ui::{Btn, El, btn, muted};

const LABEL_W: f32 = 120.0;
const FIELD_W: f32 = 320.0;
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

pub fn page(app: &CoShell) -> El<'_> {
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
        BackupPage::Confirm { summary, busy, error, .. } => {
            let mut what = column![text(summary.counts()).size(theme::FS_M).color(theme::text())].spacing(8).width(Length::Fill);
            if !summary.replaced.is_empty() {
                what = what.push(warning(tf("이 컴퓨터의 서버 {0}개가 백업 내용으로 바뀝니다: {1}", &[&summary.replaced.len(), &names(&summary.replaced)])));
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
