//! Settings dialog (⌘,): a list of pages (general, shortcuts, terminal, sync and backup, servers, SSH keys,
//! AI) down the left, each a form of right-aligned labels beside their controls, written
//! straight on the dialog; the terminal page has its parts as tabs.

use crate::i18n::{tf, tr};
use iced::widget::{Space, button, checkbox, column, container, row, text};
use iced::font::Weight;
use iced::{Alignment, Length, Padding};

use crate::app::{CoShell, Message, SettingsDraft, SettingsTab, TermTab};
use crate::settings::{self, CursorKind, Language, Scheme};
use crate::fonts;
use crate::icons::{CHAT, CHECK, DOCK_TERMINAL, GRID, KEY, MINUS, PLUG, PLUS, REFRESH, ZAP};
use crate::theme::{self, alpha};
use crate::form::group;
use crate::ui::{Btn, El, Size, btn, card_style, mono, muted};

const DIALOG_W: f32 = 880.0;
/// Pages scroll inside this, so the title and the buttons always stay visible.
const PAGE_H: f32 = 500.0;
const NAV_W: f32 = 176.0;
const NUMBER_W: f32 = 96.0;
/// The form's label column (labels are right-aligned against their controls).
const LABEL_W: f32 = 170.0;
/// Widest a drop-down or text field gets in the form.
const FIELD_W: f32 = 320.0;
const STEP_W: f32 = 28.0;
const CONTROL_H: f32 = Size::L.height();

/// (keys, what they do). macOS glyphs; ⌘ is Ctrl on other systems.
const SHORTCUTS: [(&str, &str); 15] = [
    ("⌘K", "서버 검색 · 명령"),
    ("⌘O", "서버 관리"),
    ("⌘T", "새 로컬 셸"),
    ("⌘W", "탭 닫기"),
    ("⌘1–9", "탭 선택"),
    ("⌘⇧[ / ⌘⇧]", "이전 / 다음 탭"),
    ("⌘⇧← / ⌘⇧→", "탭 순서 변경"),
    ("⌘L", "AI 대화"),
    ("⌘F", "터미널 출력 검색"),
    ("⌘G / ⌘⇧G", "이전 / 다음 결과"),
    ("⌘C / ⌘V", "복사 / 붙여넣기"),
    ("⌘ 클릭", "링크 열기"),
    ("⌘+ / ⌘−", "글꼴 크게 / 작게"),
    ("⌘0", "글꼴 크기 초기화"),
    ("⌘,", "설정"),
];

/// A label against its control, in this dialog's label column.
fn field<'a>(label: &str, control: impl Into<El<'a>>) -> El<'a> {
    crate::form::field(LABEL_W, label, control)
}

/// A line of explanation under a control, no wider than the fields.
fn hint<'a>(s: impl Into<String>) -> El<'a> {
    crate::form::hint(LABEL_W, FIELD_W, s)
}

/// One of `all`, picked from a drop-down as wide as the fields.
fn dropdown<'a, T: Copy + PartialEq + 'a>(all: &[T], current: T, name: fn(T) -> &'static str, msg: fn(T) -> Message) -> El<'a> {
    crate::form::dropdown(all, current, name, msg, FIELD_W)
}

/// A number with − and + joined to its right, the way GTK draws one.
fn stepper<'a>(value: El<'a>, minus: Option<Message>, plus: Option<Message>) -> El<'a> {
    let step = |icon, msg: Option<Message>| -> El<'a> {
        let color = if msg.is_some() { theme::text() } else { alpha(theme::text(), 0.3) };
        button(container(crate::icons::tinted(icon, 12.0, color)).center(Length::Fill)).width(STEP_W).height(Length::Fill).padding(0).on_press_maybe(msg).style(crate::ui::row_style(false, Size::S.radius())).into()
    };
    let seam = container(Space::new()).width(1).height(14).style(crate::ui::fill(theme::line_2()));
    container(row![container(value).width(NUMBER_W).padding(Padding::ZERO.left(9.0)), step(&MINUS, minus), seam, step(&PLUS, plus)].align_y(Alignment::Center))
        .height(CONTROL_H)
        .padding(2)
        .style(crate::controls::inset)
        .into()
}

/// A typed number with − / + beside it.
fn number<'a>(value: &'a str, on_input: fn(String) -> Message, on_step: fn(i8) -> Message) -> El<'a> {
    let input = crate::ui::field("", value).on_input(on_input).on_submit(Message::SettingsSave).font(crate::fonts::mono()).padding(0).style(crate::ui::bare_input_style);
    stepper(input.into(), Some(on_step(-1)), Some(on_step(1)))
}

fn shortcuts<'a>() -> El<'a> {
    let rows = SHORTCUTS.iter().map(|&(keys, what)| field(tr(what), mono(tr(keys), theme::FS_S, theme::text())));
    group(tr("단축키"), rows.collect())
}

/// The list of pages: each a line with its icon, the one showing on a neutral wash, under
/// quiet group headings.
fn nav<'a>(current: SettingsTab) -> El<'a> {
    let item = |tab: SettingsTab, name: &'a str, icon: &'static std::sync::LazyLock<iced::widget::svg::Handle>| -> El<'a> {
        let on = tab == current;
        let label = text(name).size(theme::FS_M).font(if on { crate::ui::MEDIUM } else { crate::fonts::SANS }).color(if on { theme::text() } else { theme::text_2() });
        button(row![crate::icons::tinted(icon, 14.0, if on { theme::text() } else { theme::text_2() }), label].spacing(8).align_y(Alignment::Center))
            .width(Length::Fill)
            .padding(Padding { top: 6.0, right: 8.0, bottom: 6.0, left: 10.0 })
            .on_press(Message::SettingsTab(tab))
            .style(crate::ui::row_style(on, crate::ui::R_ROW))
            .into()
    };
    let heading = |name: &'a str| -> El<'a> {
        container(text(name).size(theme::FS_S).font(crate::ui::SEMIBOLD).color(theme::text_3())).padding(Padding { top: 10.0, right: 8.0, bottom: 3.0, left: 12.0 }).into()
    };
    let list = column![
        heading(tr("전체")),
        item(SettingsTab::General, tr("일반"), &GRID),
        item(SettingsTab::Shortcuts, tr("바로 가기"), &ZAP),
        item(SettingsTab::Terminal, tr("터미널"), &DOCK_TERMINAL),
        item(SettingsTab::Backup, tr("동기화 · 백업"), &REFRESH),
        heading(tr("연결")),
        item(SettingsTab::Servers, tr("서버"), &PLUG),
        item(SettingsTab::Keys, tr("SSH 키"), &KEY),
        item(SettingsTab::Ai, "AI", &CHAT),
    ]
    .spacing(2);
    container(list.width(NAV_W)).padding(Padding { top: 6.0, right: 10.0, bottom: 10.0, left: 8.0 }).height(Length::Fill).into()
}

/// A page's content, straight on the dialog.
fn framed<'a>(content: impl Into<El<'a>>) -> El<'a> {
    container(content).clip(true).into()
}

/// The terminal page's parts.
fn tabs<'a>(current: TermTab) -> El<'a> {
    let tab = |t: TermTab, name: &str| (name.to_string(), t == current, Message::SettingsTermTab(t));
    let parts = [tab(TermTab::Text, tr("텍스트")), tab(TermTab::Colors, tr("색")), tab(TermTab::Scrolling, tr("스크롤")), tab(TermTab::Compatibility, tr("호환성"))];
    container(crate::controls::segmented(parts, false)).padding(Padding { top: 10.0, left: 18.0, ..Padding::ZERO }).into()
}

/// A page's form, scrolling inside the frame.
fn form<'a>(content: impl Into<El<'a>>) -> El<'a> {
    crate::ui::scroll(container(content).padding(Padding { top: 14.0, right: 22.0, bottom: 18.0, left: 18.0 }).width(Length::Fill)).height(Length::Fill).into()
}

pub fn dialog<'a>(app: &'a CoShell, d: &'a SettingsDraft) -> El<'a> {
    let page: El<'a> = match d.tab {
        SettingsTab::General => framed(form(general(d))),
        SettingsTab::Shortcuts => framed(form(shortcuts())),
        SettingsTab::Terminal => column![tabs(d.term_tab), framed(form(terminal(d)))].spacing(10).into(),
        SettingsTab::Backup => framed(form(crate::ui_backup::page(app))),
        SettingsTab::Servers => framed(container(crate::ui_servers::manage(app)).padding([14, 18])),
        SettingsTab::Keys => framed(container(crate::ui_keys::page(app)).padding([14, 18])),
        SettingsTab::Ai => match &app.ai.settings {
            Some(s) => framed(container(crate::ui_ai::settings_page(s)).padding([14, 18])),
            None => Space::new().into(),
        },
    };
    // The sidebar runs the dialog's whole height; the page and its buttons sit beside it.
    let mut side = column![container(page).width(Length::Fill).height(Length::Fill)].spacing(12);
    if let Some(e) = &d.error {
        side = side.push(text(e.clone()).size(theme::FS_S).color(theme::err_tx()));
    }
    side = side.push(
        row![
            Space::new().width(Length::Fill),
            btn(tr("취소"), Btn::Plain, Some(Message::SettingsClose)),
            btn(tr("저장"), Btn::Primary, Some(Message::SettingsSave)),
        ]
        .spacing(8),
    );
    let body = row![nav(d.tab), container(Space::new()).width(1).height(Length::Fill).style(crate::ui::fill(theme::line())), container(side).padding(Padding { top: 4.0, right: 14.0, bottom: 14.0, left: 0.0 }).width(Length::Fill)].height(PAGE_H + 68.0);
    let card = column![crate::form::title_bar(tr("설정")), body];
    container(card).padding(1).width(DIALOG_W).style(card_style()).into()
}

/// Settings for the whole app.
fn general(d: &SettingsDraft) -> El<'_> {
    let s = &d.s;
    column![
        group(tr("언어"), vec![field(tr("화면 언어"), dropdown(&Language::ALL, s.language, Language::label, Message::SettingsLanguage)), hint(tr("메뉴 막대는 앱을 다시 시작한 뒤 바뀝니다."))]),
        group(
            "AI",
            vec![
                field(tr("AI에 첨부할 출력 줄 수"), number(&d.attach_lines, Message::SettingsAttachLines, Message::SettingsAttachLinesStep)),
                hint(tf("{0}–{1}줄", &[&settings::ATTACH_LINES_MIN, &settings::ATTACH_LINES_MAX])),
            ]
        ),
        group(
            tr("업데이트"),
            vec![
                checkbox(s.update_check).label(tr("업데이트 자동 확인 (10분마다)")).on_toggle(Message::SettingsUpdateCheck).size(theme::FS_L).style(crate::ui::check_style).text_size(13.0).into(),
                muted(tr("GitHub에서 새 버전이 있는지만 확인합니다. 설치는 상태바에서 직접 고릅니다.")),
            ]
        ),
    ]
    .spacing(24)
    .into()
}

/// Height of a line in the list of fonts, and how many show before it scrolls.
pub(crate) const FONT_ROW_H: f32 = 30.0;
const FONT_ROWS: usize = 6;

/// A font in the list: what the setting holds (nothing: the bundled one), what it is called.
pub(crate) struct Listed {
    pub name: &'static str,
    label: String,
    face: fonts::Face,
}

/// The fixed-width fonts `query` finds, the bundled one first.
pub(crate) fn fonts_listed(query: &str) -> Vec<Listed> {
    let bundled = Listed { name: "", label: tf("{0} (기본)", &[&"Hack"]), face: fonts::Face::DEFAULT };
    let installed = fonts::installed().iter().filter(|f| crate::hangul::matches(&[&f.names], query)).map(|f| Listed { name: &f.name, label: f.label.clone(), face: f.face });
    crate::hangul::matches(&[&bundled.label], query).then_some(bundled).into_iter().chain(installed).collect()
}

/// The face the draft's font is drawn in, and its name; `None` for one that is not installed.
fn chosen(name: &str) -> (Option<fonts::Face>, String) {
    match fonts_listed("").into_iter().find(|f| f.name == name) {
        Some(f) => (Some(f.face), f.label),
        None => (None, tf("{0} (설치되지 않음)", &[&name])),
    }
}

/// The font in use, written in itself. Pressing it opens the list under it.
fn font_button(d: &SettingsDraft) -> El<'_> {
    let (face, label) = chosen(&d.s.font_family);
    let name = text(label).size(theme::FS_M).font(face.map_or(fonts::SANS, |f| f.at(Weight::Normal))).color(if face.is_some() { theme::text() } else { theme::warn() }).wrapping(text::Wrapping::None);
    let face = row![container(name).width(Length::Fill).clip(true), crate::ui_sidebar::chevron(if d.fonts.is_some() { -1.0 } else { 1.0 }, theme::text_2())].spacing(8).align_y(Alignment::Center);
    button(container(face).center_y(Length::Fill)).width(FIELD_W).height(CONTROL_H).padding([0, 11]).on_press(Message::SettingsFonts).style(crate::controls::btn_style(Btn::Plain, Size::L)).into()
}

/// The fonts to choose from, each written in itself: type to find one, ↑ and ↓ to try them.
fn font_list(d: &SettingsDraft) -> El<'_> {
    let Some(query) = &d.fonts else { return hint(tr("이 컴퓨터에 설치된 고정폭 글꼴에서 고릅니다.")) };
    let shown = fonts_listed(query);
    let rows: Vec<El<'_>> = shown
        .into_iter()
        .map(|f| {
            let on = f.name == d.s.font_family;
            let label = crate::controls::found(&f.label, query, theme::FS_M, f.face.at(Weight::Normal), if on { theme::text() } else { theme::slate_300() });
            let mark: El<'_> = if on { crate::icons::tinted(&CHECK, 13.0, theme::text()) } else { Space::new().into() };
            button(container(row![container(label).width(Length::Fill).clip(true), mark].spacing(8).align_y(Alignment::Center)).center_y(Length::Fill))
                .width(Length::Fill)
                .height(FONT_ROW_H)
                .padding([0, 10])
                .on_press(Message::SettingsFontFamily(f.name.to_string()))
                .style(crate::ui::row_style(on, Size::S.radius()))
                .into()
        })
        .collect();
    let list: El<'_> = if rows.is_empty() {
        container(muted(tf("‘{0}’ 글꼴이 없습니다", &[&query.trim()]))).center(Length::Fill).height(FONT_ROW_H * 2.0).into()
    } else {
        // Whole rows and a half: the cut one says there are more.
        let h = if rows.len() > FONT_ROWS { FONT_ROW_H * (FONT_ROWS as f32 + 0.5) } else { FONT_ROW_H * rows.len() as f32 };
        crate::ui::scroll(column(rows)).id(crate::app::FONT_LIST).height(h).into()
    };
    let search = crate::ui::search(tr("글꼴 이름 검색"), query, Some(crate::app::FONT_SEARCH_INPUT), Size::M, Message::SettingsFontQuery, Some(Message::SettingsFontDone), None);
    crate::form::under(LABEL_W, crate::controls::menu_card(FIELD_W, [search, Space::new().height(4).into(), list]))
}

/// How the terminal will look: letters that are easily taken for each other, and Hangul.
fn sample(s: &settings::Settings) -> El<'_> {
    let face = chosen(&s.font_family).0.unwrap_or(fonts::Face::DEFAULT);
    let line = |t: &'static str, w: Weight, c: iced::Color| text(t).size(s.font_size).font(face.at(w)).color(c).wrapping(text::Wrapping::None);
    let words = column![
        row![line("~/work ", Weight::Normal, theme::text_2()), line("ls -al {}[]() 0O 1lI", Weight::Bold, theme::text())],
        line("drwxr-xr-x  8 deploy  256 로그 폴더", Weight::Normal, theme::slate_300()),
    ]
    .spacing(4);
    container(words).padding([10, 12]).width(FIELD_W).clip(true).style(crate::controls::inset).into()
}

/// How terminals look and behave, by tab.
fn terminal(d: &SettingsDraft) -> El<'_> {
    let s = &d.s;
    match d.term_tab {
        TermTab::Text => {
            let size = stepper(
                mono(format!("{}", s.font_size), theme::FS_M, theme::text()),
                (s.font_size > settings::FONT_SIZE_MIN).then_some(Message::SettingsFontSize(-1)),
                (s.font_size < settings::FONT_SIZE_MAX).then_some(Message::SettingsFontSize(1)),
            );
            column![
                group(tr("글씨 모양"), vec![field(tr("글꼴"), font_button(d)), font_list(d), field(tr("글꼴 크기"), size), crate::form::under(LABEL_W, sample(s))]),
                group(tr("커서"), vec![field(tr("커서 모양"), dropdown(&CursorKind::ALL, s.cursor, CursorKind::label, Message::SettingsCursor))]),
            ]
            .spacing(24)
            .into()
        }
        TermTab::Colors => group(
            tr("색 구성"),
            vec![field(tr("색 구성"), dropdown(&Scheme::ALL, s.scheme, Scheme::label, Message::SettingsScheme)), hint(tr("밝은 색 구성은 앱 전체를 밝게 바꿉니다. 나머지는 터미널 영역에만 적용됩니다."))],
        ),
        TermTab::Scrolling => group(
            tr("스크롤"),
            vec![
                field(tr("스크롤백 줄 수"), number(&d.scrollback, Message::SettingsScrollback, Message::SettingsScrollbackStep)),
                hint(tf("{0}–{1}줄", &[&settings::SCROLLBACK_MIN, &settings::SCROLLBACK_MAX])),
            ],
        ),
        TermTab::Compatibility => group(
            tr("키보드"),
            vec![
                checkbox(s.option_as_meta).label(tr("Option 키를 Meta로 사용 (셸에서 단어 단위 이동)")).on_toggle(Message::SettingsOptionMeta).size(theme::FS_L).style(crate::ui::check_style).text_size(13.0).into(),
                muted(tr("끄면 Option 조합으로 특수 문자를 입력합니다.")),
            ],
        ),
    }
}
