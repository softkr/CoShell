//! The AI conversation (shown on the chat sheet over the terminal) and the AI settings dialog.

use crate::i18n::{tf, tr};
use coshell_ai::profile::KeySource;
use coshell_ai::{AuthStyle, Format, Role, chat_url, models_url};
use iced::widget::text::Span;
use iced::widget::text_editor;
use iced::widget::{Space, button, column, container, pick_list, row, span, text, text_input};
use iced::{Alignment, Background, Border, Color, Font, Length, Padding};

use crate::ai::{Exec, ExecState, Settings, Turn};
use crate::app::{CoShell, Message, Phase, Tab, TabId};
use crate::assist::{self, Risk, Segment};
use crate::theme::{self, alpha};
use crate::icons::{CHECK, CHEVRON_DOWN, CHEVRON_RIGHT, COPY, PAPERCLIP, PENCIL, PLUS, X};
use crate::selectable::Selectable;
use crate::ui::{Btn, El, SEMIBOLD, btn, icon_btn, input_style, mono, muted, tip};

/// The first code block's run button (tests click it by this id).
pub const RUN_BTN: &str = "ai-run";

/// The AI settings form's label column.
const AI_LABEL_W: f32 = 70.0;
/// Height of the multi-line fields in the AI advanced settings.
const ADV_EDITOR_H: f32 = 64.0;
/// Output of a command the assistant ran scrolls beyond this.
const EXEC_OUTPUT_MAX_H: f32 = 240.0;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ProfileChoice {
    id: String,
    name: String,
}
impl std::fmt::Display for ProfileChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FormatChoice(Format);
impl std::fmt::Display for FormatChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.label())
    }
}

/// What the assistant is told it is looking at.
/// Title length passed on (it is set by the remote shell, so it is kept short and plain).
const TITLE_MAX: usize = 80;

pub fn target_label(tab: &Tab) -> String {
    let mut label = if tab.is_local() {
        "local shell on this computer".to_string()
    } else {
        let mut r = tab.route.clone();
        let target = r.pop().unwrap_or_default();
        if r.is_empty() { format!("SSH {target}") } else { format!("SSH {target} (via {})", r.join(" -> ")) }
    };
    // Usually `user@host: ~/dir`, i.e. where commands will run.
    let title: String = tab.title.chars().filter(|c| !c.is_control() && *c != '"').take(TITLE_MAX).collect();
    if !title.trim().is_empty() {
        label.push_str(&format!(", terminal title \"{}\"", title.trim()));
    }
    label
}

/// The profile in use, as a small badge that opens the list of profiles.
fn profile_pick(app: &CoShell) -> El<'_> {
    let ai = &app.ai;
    let active = ai.active();
    let choices: Vec<ProfileChoice> =
        ai.store.profiles.iter().map(|p| ProfileChoice { id: p.id.clone(), name: p.name.clone() }).collect();
    let selected = choices.iter().find(|c| c.id == active.id).cloned();
    let profile = pick_list(choices, selected, |c: ProfileChoice| Message::AiProfile(c.id))
        .text_size(10)
        .font(crate::fonts::MONO)
        .padding([1, 7])
        .handle(pick_list::Handle::None)
        .style(|_, st| pick_list::Style {
            text_color: theme::TEXT_2,
            placeholder_color: theme::TEXT_3,
            handle_color: theme::TEXT_2,
            background: Background::Color(if matches!(st, pick_list::Status::Hovered | pick_list::Status::Opened { .. }) { theme::BG_3 } else { theme::BG_2 }),
            border: Border { color: theme::LINE, width: 1.0, radius: crate::ui::R_PILL.into() },
        })
        .menu_style(crate::ui::menu_style);
    tip(profile, tf("모델: {0}", &[&active.model]), iced::widget::tooltip::Position::Top)
}

/// The chat sheet's tools, under the conversation: what the assistant may read
/// (the terminal itself, an attached piece of output) and which profile answers.
pub(crate) fn sheet_tools<'a>(app: &'a CoShell, tab: &'a Tab) -> El<'a> {
    let id = tab.id;
    // "Context link": the assistant reads the terminal itself (runs read-only commands and sees their output).
    let context = iced::widget::checkbox(app.settings.ai_agent)
        .label(tr("컨텍스트 연동"))
        .on_toggle(|_| Message::AiAutoRun)
        .size(12)
        .spacing(6)
        .text_size(11)
        .style(|_, st| {
            let on = matches!(st, iced::widget::checkbox::Status::Active { is_checked: true } | iced::widget::checkbox::Status::Hovered { is_checked: true });
            iced::widget::checkbox::Style {
                background: Background::Color(if on { theme::ACCENT } else { theme::BG_0 }),
                icon_color: theme::ON_ACCENT,
                border: Border { color: if on { theme::ACCENT } else { theme::LINE_2 }, width: 1.0, radius: 3.0.into() },
                text_color: Some(theme::TEXT_2),
            }
        });
    let mut tools = row![tip(
        context,
        tr("켜면 AI가 조회 명령을 직접 실행하고 결과를 읽어 답합니다 (변경·위험 명령은 ▶로 직접)"),
        iced::widget::tooltip::Position::Top
    )]
    .spacing(8)
    .align_y(Alignment::Center);
    tools = tools.push(match &tab.chat.attachment {
        Some(a) => {
            let masked = if a.secrets > 0 { tf(" · 마스킹 {0}", &[&a.secrets]) } else { String::new() };
            row![
                chip(format!("{}{masked}", a.label)),
                button(crate::icons::tinted(&X, 11.0, theme::TEXT_3)).padding(3).style(crate::ui::btn_style(Btn::Ghost)).on_press(Message::AiDetach(id)),
            ]
            .align_y(Alignment::Center)
            .into()
        }
        None => icon_btn(&PAPERCLIP, tr("터미널 출력을 AI 질문에 첨부"), Btn::Ghost, Some(Message::AiAttach(id))),
    });
    tools = tools.push(Space::new().width(Length::Fill)).push(profile_pick(app));
    container(tools).padding(Padding { top: 6.0, right: 14.0, bottom: 6.0, left: 16.0 }).into()
}



/// Space between turns.
const TURN_GAP: f32 = 16.0;

/// Widest the welcome's suggestions get in the chat sheet.
const SHEET_WELCOME_W: f32 = 420.0;

/// The chat sheet's conversation: as tall as what was said, up to `max_height`.
/// `face`: the welcome's expression; `fold`: seconds into the working reply's fold cycle.
pub(crate) fn sheet_conversation(tab: &Tab, guard: bool, fold: f32, max_height: f32) -> El<'_> {
    match turns(tab, guard, fold) {
        Some(col) => container(crate::ui::scroll(col).anchor_bottom()).max_height(max_height).into(),
        None => container(container(welcome(tab)).max_width(SHEET_WELCOME_W)).center_x(Length::Fill).into(),
    }
}

/// The turns so far, or `None` before the first question: each question in a box of its
/// own, and under it the reply as a timeline, a dot per step on one thin line: what it said
/// (grey), each command it ran (green done, red failed, blue running), each it suggests (amber:
/// yours to run) and what it is doing now.
fn turns(tab: &Tab, guard: bool, fold: f32) -> Option<iced::widget::Column<'_, Message>> {
    let chat = &tab.chat;
    if chat.turns.is_empty() && chat.error.is_none() {
        return None;
    }
    // A command result fed back to the model is hidden: it shows on the command itself.
    let shown: Vec<usize> = (0..chat.turns.len()).filter(|&i| !chat.turns[i].hidden).collect();
    let newest = shown.iter().rev().copied().find(|&i| chat.turns[i].role == Role::Assistant);
    // The steps in order; a question breaks the line.
    let mut items: Vec<(Option<Node>, El<'_>)> = Vec::new();
    for &i in &shown {
        let t = &chat.turns[i];
        match t.role {
            Role::User => items.push((None, user_turn(t))),
            Role::Assistant => {
                let working = newest == Some(i) && chat.is_streaming();
                items.extend(reply_steps(tab, i, t, working.then_some(fold), guard));
            }
        }
    }
    if let Some(e) = &chat.error {
        items.push((Some(Node::still(theme::ERR)), error_card(tab.id, e)));
    }
    let nodes: Vec<bool> = items.iter().map(|(node, _)| node.is_some()).collect();
    let n = items.len();
    let mut col = column![].padding(Padding { top: 16.0, right: 16.0, bottom: 16.0, left: 12.0 });
    for (k, (node, content)) in items.into_iter().enumerate() {
        let up = k > 0 && nodes[k - 1];
        let down = k + 1 < n && nodes[k + 1];
        let gap = Space::new().height(if k + 1 == n { 0.0 } else if node.is_some() && down { STEP_GAP } else { TURN_GAP });
        col = col.push(match node {
            Some(node) => {
                let line = iced::widget::canvas(Line { node, up, down }).width(LINE_W).height(Length::Fill);
                El::from(row![line, column![content, gap].width(Length::Fill)].spacing(10))
            }
            None => column![content, gap].into(),
        });
    }
    Some(col)
}

/// Space between the steps of a reply, and around a question.
const STEP_GAP: f32 = 14.0;
/// The timeline's column, and how far down a step its dot sits (level with its first line).
const LINE_W: f32 = 14.0;
const DOT_Y: f32 = 11.0;
const DOT_R: f32 = 3.5;

/// A step's dot: its colour, and the moment of its pulse while it is going on.
#[derive(Clone, Copy)]
struct Node {
    colour: Color,
    pulse: Option<f32>,
}

impl Node {
    fn still(colour: Color) -> Self {
        Self { colour, pulse: None }
    }
}

/// A step's piece of the timeline: the line through it (joined to the steps above and below)
/// and its dot, which sends out a ring while the step is going on.
struct Line {
    node: Node,
    up: bool,
    down: bool,
}

impl iced::widget::canvas::Program<Message> for Line {
    type State = ();

    fn draw(&self, _: &(), renderer: &iced::Renderer, _: &iced::Theme, bounds: iced::Rectangle, _: iced::mouse::Cursor) -> Vec<iced::widget::canvas::Geometry> {
        use iced::Point;
        use iced::widget::canvas::{Frame, Path, Stroke};
        let mut frame = Frame::new(renderer, bounds.size());
        let x = (bounds.width / 2.0).round() + 0.5;
        let rule = Stroke::default().with_width(1.0).with_color(theme::LINE_2);
        if self.up {
            frame.stroke(&Path::line(Point::new(x, 0.0), Point::new(x, DOT_Y - DOT_R - 3.0)), rule);
        }
        if self.down {
            frame.stroke(&Path::line(Point::new(x, DOT_Y + DOT_R + 3.0), Point::new(x, bounds.height)), rule);
        }
        let c = Point::new(x, DOT_Y);
        if let Some(t) = self.node.pulse {
            let ring = (t / STEP_PULSE).fract();
            frame.stroke(&Path::circle(c, DOT_R + 5.0 * ring), Stroke::default().with_width(1.2).with_color(alpha(self.node.colour, 0.7 * (1.0 - ring))));
        }
        frame.fill(&Path::circle(c, DOT_R), self.node.colour);
        vec![frame.into_geometry()]
    }
}

/// How often a step that is going on sends out a ring (s).
const STEP_PULSE: f32 = 1.2;

/// What the working reply is doing, with dots that count up as the fold turns.
fn working_label<'a>(t: &Turn, fold: f32) -> El<'a> {
    let doing = if t.execs.iter().any(|e| e.state == ExecState::Running) {
        tr("명령 실행 중")
    } else if t.text.trim().is_empty() {
        tr("생각 중")
    } else {
        tr("답변 작성 중")
    };
    let dots = ".".repeat(1 + (fold / WORKING_DOT_SECS) as usize % 3);
    text(format!("{doing}{dots}")).size(12).font(SEMIBOLD).color(theme::ACCENT_TX).into()
}

/// The AI page's mark: a white sparkle on the purple tile it has in the settings sidebar.
fn ai_tile<'a>() -> El<'a> {
    container(crate::icons::tinted(&crate::icons::SPARKLES, 14.0, Color::WHITE))
        .center(24)
        .style(|_| {
            let face = iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI)).add_stop(0.0, Color::from_rgb8(0xC2, 0x74, 0xFF)).add_stop(1.0, Color::from_rgb8(0xA8, 0x55, 0xE8));
            container::Style {
                background: Some(Background::Gradient(face.into())),
                border: Border { radius: 7.0.into(), ..Default::default() },
                shadow: iced::Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.25), offset: iced::Vector::new(0.0, 1.0), blur_radius: 2.0 },
                ..Default::default()
            }
        })
        .into()
}

/// How long each of the working label's dots lasts.
const WORKING_DOT_SECS: f32 = 0.45;

fn welcome(tab: &Tab) -> El<'_> {
    let id = tab.id;
    let suggestions: &[(&str, bool)] = if tab.is_local() {
        &[(tr("마지막 출력에서 문제를 찾아줘"), true), (tr("이 폴더에서 용량 큰 파일 찾는 명령"), false)]
    } else {
        &[(tr("마지막 출력에서 문제를 찾아줘"), true), (tr("디스크를 많이 쓰는 디렉터리 찾는 명령"), false), (tr("최근 1시간 에러 로그 보는 명령"), false)]
    };
    let mut col = column![
        text(tf("{0}에 대해서 물어보세요", &[&tab.custom_name.as_deref().unwrap_or(&tab.name)])).size(13).font(SEMIBOLD).color(theme::SLATE_100),
        muted(tr("터미널 출력은 직접 첨부할 때만 전송됩니다")),
        Space::new().height(12),
    ]
    .spacing(4)
    .align_x(Alignment::Center);
    for (s, attach) in suggestions {
        col = col.push(
            button(text(*s).size(12.5))
                .width(Length::Fill)
                .padding([10, 14])
                .on_press(Message::AiSuggest(id, (*s).to_string(), *attach))
                .style(|_, st| {
                    let hover = matches!(st, iced::widget::button::Status::Hovered);
                    iced::widget::button::Style {
                        background: Some(Background::Color(if hover { theme::BG_3 } else { alpha(theme::BG_2, 0.6) })),
                        text_color: if hover { theme::ACCENT_HI } else { theme::TEXT },
                        border: Border { color: if hover { theme::LINE_2 } else { theme::LINE }, width: 1.0, radius: crate::ui::R_CARD.into() },
                        ..Default::default()
                    }
                }),
        );
        col = col.push(Space::new().height(2));
    }
    container(col).padding(16).into()
}

/// An attachment's label, marked with a paperclip.
fn chip<'a>(label: String) -> El<'a> {
    container(row![crate::icons::tinted(&PAPERCLIP, 11.0, theme::TEXT_2), text(label).size(11).color(theme::TEXT_2)].spacing(5).align_y(Alignment::Center))
        .padding([2, 8])
        .style(|_| container::Style {
            background: Some(Background::Color(theme::BG_0)),
            border: Border { color: theme::LINE, width: 1.0, radius: 6.0.into() },
            ..Default::default()
        })
        .into()
}

type Spans<'a> = Vec<Span<'a, (), Font>>;

/// Text the reader can drag over and copy (⌘C), one span list per line.
fn selectable<'a>(lines: Vec<Spans<'a>>, font: Font, size: f32, line_height: f32) -> El<'a> {
    Selectable::new(lines, Message::AiCopy).font(font).size(size).line_height(line_height).selection(alpha(theme::ACCENT, 0.35)).into()
}

/// Plain `s` in one colour, selectable.
fn plain<'a>(s: &str, font: Font, size: f32, line_height: f32, color: Color) -> El<'a> {
    selectable(s.lines().map(|l| vec![span(l.to_string()).color(color)]).collect(), font, size, line_height)
}

/// Monospace output, selectable.
fn mono_sel<'a>(s: &str, size: f32, color: Color) -> El<'a> {
    plain(s, crate::fonts::MONO, size, (size * 1.4).round(), color)
}

fn user_turn(t: &Turn) -> El<'_> {
    let mut col = column![].spacing(6);
    if let Some(a) = &t.attachment {
        col = col.push(chip(a.to_string()));
    }
    col = col.push(plain(&t.text, crate::fonts::SANS, 13.0, 13.0 * 1.625, theme::TEXT));
    // A question: a box across the conversation, the reply's timeline under it.
    container(col)
        .padding([10, 14])
        .width(Length::Fill)
        .style(|_| container::Style {
            background: Some(Background::Color(alpha(Color::WHITE, 0.035))),
            border: Border { color: theme::LINE_2, width: 1.0, radius: 10.0.into() },
            text_color: Some(theme::TEXT),
            ..Default::default()
        })
        .into()
}

const BOLD: Font = Font { weight: iced::font::Weight::Semibold, ..crate::fonts::SANS };

/// Bold numbers, sizes and warnings stand out in amber (the design's rule).
fn warn_bold(s: &str) -> bool {
    s.contains('%') || s.contains("GB") || s.ends_with('G') || s.contains("G ") || ["경고", "주의", "위험"].iter().any(|w| s.contains(w))
}

/// One line of Markdown inline text: `code` and **bold**.
fn inline<'a>(s: &str, size: f32, bold_all: bool) -> El<'a> {
    let mut spans: Vec<Span<'a, (), Font>> = Vec::new();
    for (i, part) in s.split('`').enumerate() {
        if i % 2 == 1 {
            spans.push(span(format!(" {part} ")).font(crate::fonts::MONO).size(size - 1.0).color(theme::ACCENT_TX).background(theme::BG_0));
            continue;
        }
        for (j, piece) in part.split("**").enumerate() {
            if piece.is_empty() {
                continue;
            }
            let sp = span(piece.to_string()).color(theme::TEXT);
            spans.push(if j % 2 == 1 {
                sp.font(BOLD).color(if warn_bold(piece) { theme::WARN } else { theme::SLATE_100 })
            } else if bold_all {
                sp.font(BOLD)
            } else {
                sp
            });
        }
    }
    selectable(vec![spans], crate::fonts::SANS, size, size * 1.625)
}

fn table_cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| c.trim().to_string()).collect()
}

fn is_table_rule(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

fn table<'a>(rows: Vec<Vec<String>>) -> El<'a> {
    let width = rows.iter().map(Vec::len).max().unwrap_or(1);
    let mut col = column![];
    for (r, cells) in rows.into_iter().enumerate() {
        let head = r == 0;
        let line = row((0..width).map(|c| {
            let v = cells.get(c).cloned().unwrap_or_default();
            container(inline(&v, 12.0, head)).padding([5, 8]).width(Length::FillPortion(1)).into()
        }));
        col = col.push(container(line).width(Length::Fill).style(move |_| container::Style {
            background: head.then_some(Background::Color(theme::BG_2)),
            border: Border { color: theme::LINE, width: if head { 0.0 } else { 0.5 }, radius: 0.0.into() },
            ..Default::default()
        }));
    }
    container(col)
        .width(Length::Fill)
        .clip(true)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::BG_0)),
            border: Border { color: theme::LINE_2, width: 1.0, radius: crate::ui::R_CONTROL.into() },
            ..Default::default()
        })
        .into()
}

/// The model's prose as light Markdown: headings, lists, tables, **bold**, `code`.
fn prose<'a>(s: &str) -> El<'a> {
    let mut col = column![].spacing(5);
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let flush_para = |col: iced::widget::Column<'a, Message>, para: &mut Vec<&str>| {
        if para.is_empty() {
            return col;
        }
        let text = para.join(" ");
        para.clear();
        col.push(inline(&text, 13.0, false))
    };
    for line in s.lines() {
        let t = line.trim();
        if t.starts_with('|') {
            col = flush_para(col, &mut para);
            if !is_table_rule(t) {
                rows.push(table_cells(t));
            }
            continue;
        }
        if !rows.is_empty() {
            col = col.push(table(std::mem::take(&mut rows)));
        }
        if t.is_empty() {
            col = flush_para(col, &mut para);
        } else if let Some(h) = t.strip_prefix("### ").or_else(|| t.strip_prefix("## ")).or_else(|| t.strip_prefix("# ")) {
            col = flush_para(col, &mut para);
            col = col.push(container(inline(h, 13.0, true)).padding(Padding::ZERO.top(4.0)));
        } else if let Some(item) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            col = flush_para(col, &mut para);
            col = col.push(row![text("•").size(13).color(theme::TEXT_3), inline(item, 13.0, false)].spacing(8));
        } else if let Some((n, item)) = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
            col = flush_para(col, &mut para);
            col = col.push(row![text(format!("{n}.")).size(13).color(theme::TEXT_3), inline(item, 13.0, false)].spacing(6));
        } else {
            para.push(t);
        }
    }
    col = flush_para(col, &mut para);
    if !rows.is_empty() {
        col = col.push(table(rows));
    }
    col.into()
}

/// Card around a command (suggested or run).
fn cmd_card_style(line: Color) -> impl Fn(&iced::Theme) -> container::Style {
    move |_| container::Style {
        background: Some(Background::Color(alpha(theme::BG_0, 0.9))),
        border: Border { color: line, width: 1.0, radius: crate::ui::R_CARD.into() },
        ..Default::default()
    }
}

/// `>_ command` on one line, cut with … (the full text on hover).
fn cmd_line<'a>(cmd: &str) -> El<'a> {
    let first = cmd.lines().next().unwrap_or("");
    let shown = if cmd.lines().count() > 1 { format!("{first} …") } else { first.to_string() };
    let line = row![
        text(">_").size(12).font(crate::fonts::MONO).color(theme::ACCENT_TX),
        container(text(shown).size(12).font(crate::fonts::MONO).color(theme::TEXT).wrapping(text::Wrapping::None)).width(Length::Fill).clip(true),
    ]
    .spacing(6)
    .align_y(Alignment::Center);
    tip(container(line).width(Length::Fill), cmd.to_string(), iced::widget::tooltip::Position::Top)
}

/// Small bordered button on a command card (해석, ✎).
fn card_btn<'a>(content: impl Into<El<'a>>, msg: Option<Message>) -> button::Button<'a, Message> {
    button(content).padding([4, 8]).on_press_maybe(msg).style(|_, st| {
        let hover = matches!(st, button::Status::Hovered | button::Status::Pressed);
        button::Style {
            background: Some(Background::Color(if hover { theme::BG_3 } else { theme::BG_2 })),
            text_color: if hover { theme::ACCENT_HI } else { theme::SLATE_300 },
            border: Border { color: theme::LINE, width: 1.0, radius: 6.0.into() },
            ..Default::default()
        }
    })
}

/// A command that was run, as a step: `실행  cmd` with 해석 and its status, then a panel of
/// what went in (IN) and what came out (OUT: the first lines, all of it on click).
fn exec_panel<'a>(tab: &'a Tab, index: usize, run: usize, e: &'a Exec) -> El<'a> {
    let (color, status, done) = match &e.state {
        ExecState::Running => (theme::INFO, tr("실행 중…").to_string(), false),
        ExecState::Typed => (theme::TEXT_2, tr("터미널에 입력함").to_string(), false),
        ExecState::Done { exit: Some(0) | None, .. } => (theme::OK, tr("실행 완료").to_string(), true),
        ExecState::Done { exit: Some(code), .. } => (theme::WARN, tf("종료 코드 {0}", &[code]), true),
        ExecState::Failed(_) => (theme::ERR_TX, tr("실행하지 못함").to_string(), false),
    };
    let interpret = tf("방금 실행한 `{0}` 결과를 해석하고 다음 단계를 알려줘.", &[&e.cmd]);
    let mut head = row![
        text(if e.manual { tr("실행") } else { tr("조회") }).size(13).font(SEMIBOLD).color(theme::TEXT),
        container(text(e.cmd.lines().next().unwrap_or("").to_string()).size(12.5).color(theme::TEXT_2).wrapping(text::Wrapping::None)).width(Length::Fill).clip(true),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if done {
        head = head.push(tip(
            card_btn(text(tr("해석")).size(10), (!tab.chat.is_streaming()).then(|| Message::AiSuggest(tab.id, interpret, false))),
            tr("AI에게 결과 해석 요청"),
            iced::widget::tooltip::Position::Top,
        ));
    }
    head = head.push(text(status).size(11).font(crate::ui::MEDIUM).color(color));
    // What went in and what came out, each under a small grey label; both can be selected.
    let label = |s: &'static str| container(text(s).size(10.5).font(crate::fonts::MONO).color(theme::TEXT_3)).width(IO_LABEL_W);
    let input = row![label("IN"), container(mono_sel(&e.cmd, 11.5, theme::TEXT)).width(Length::Fill)].padding([8, 12]);
    let out_text = match &e.state {
        ExecState::Done { output, .. } if output.trim().is_empty() => tr("(출력 없음)").to_string(),
        ExecState::Done { output, .. } => output.trim_end().to_string(),
        ExecState::Failed(err) => err.clone(),
        ExecState::Running => tr("실행 중…").to_string(),
        ExecState::Typed => tr("터미널에 입력함").to_string(),
    };
    let lines = out_text.lines().count();
    let more = lines > OUT_PREVIEW;
    let shown = if e.open || !more { out_text } else { out_text.lines().take(OUT_PREVIEW).collect::<Vec<_>>().join("\n") };
    let mut out_body = column![if e.open {
        container(crate::ui::scroll(container(mono_sel(&shown, 11.0, theme::SLATE_300)).width(Length::Fill)).height(Length::Shrink)).max_height(EXEC_OUTPUT_MAX_H).into()
    } else {
        mono_sel(&shown, 11.0, theme::SLATE_300)
    }]
    .spacing(4);
    // Opening and closing is its own link, so dragging over the output only selects.
    if more {
        let toggle = if e.open { tr("접기").to_string() } else { format!("… {}", tf("{0}줄 더", &[&(lines - OUT_PREVIEW)])) };
        out_body = out_body.push(button(text(toggle).size(11).font(crate::fonts::MONO)).padding(0).on_press(Message::AgentToggle(tab.id, index, run)).style(|_, st| button::Style {
            text_color: if matches!(st, button::Status::Hovered | button::Status::Pressed) { theme::ACCENT_HI } else { theme::TEXT_3 },
            ..Default::default()
        }));
    }
    let output = row![label("OUT"), container(out_body).width(Length::Fill)].width(Length::Fill).padding([8, 12]);
    let panel = container(column![input, crate::ui::rule(true), output]).width(Length::Fill).clip(true).style(cmd_card_style(theme::LINE));
    let mut col = column![head, panel].spacing(8);
    let waiting = tab.env == crate::hosts::Env::Prod && !e.sent && matches!(e.state, ExecState::Done { .. } | ExecState::Failed(_));
    if waiting {
        col = col.push(
            row![
                muted(tr("운영 서버라 결과를 AI에 보내기 전에 확인합니다")),
                Space::new().width(Length::Fill),
                btn(tr("AI에 보내기"), Btn::Primary, (!tab.chat.is_streaming()).then_some(Message::AgentSend(tab.id))),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

/// The IN / OUT labels' column, and how many lines of output show before it is opened.
const IO_LABEL_W: f32 = 40.0;
const OUT_PREVIEW: usize = 6;

/// A reply's steps: what it says, then each of its commands (run or suggested), in the order
/// it gave them; while it is being worked on (`working`: seconds into the cycle), what it is
/// doing last.
fn reply_steps<'a>(tab: &'a Tab, index: usize, t: &'a Turn, working: Option<f32>, guard: bool) -> Vec<(Option<Node>, El<'a>)> {
    let mut steps: Vec<(Option<Node>, El<'a>)> = Vec::new();
    let mut said: Vec<String> = Vec::new();
    let flush = |said: &mut Vec<String>, steps: &mut Vec<(Option<Node>, El<'a>)>| {
        if !said.is_empty() {
            steps.push((Some(Node::still(theme::SLATE_300)), prose(&said.join("\n\n"))));
            said.clear();
        }
    };
    for seg in assist::segments(&t.text) {
        match seg {
            Segment::Text(s) => {
                if !s.trim().is_empty() {
                    said.push(s);
                }
            }
            Segment::Code { lang, code, closed } => {
                flush(&mut said, &mut steps);
                // A command that was run shows its run (the latest) instead of a ▶ card.
                let cmd = assist::command_text(&code);
                steps.push(match t.execs.iter().enumerate().rev().find(|(_, e)| e.cmd == cmd) {
                    Some((j, e)) => (Some(exec_node(e, working)), exec_panel(tab, index, j, e)),
                    None => (Some(Node::still(theme::WARN)), command_card(tab, index, lang, code, closed, guard)),
                });
            }
        }
    }
    flush(&mut said, &mut steps);
    if t.stopped {
        steps.push((Some(Node::still(theme::TEXT_3)), muted(tr("응답을 중지했습니다"))));
    }
    if let Some(fold) = working {
        steps.push((Some(Node { colour: theme::INFO, pulse: Some(fold) }), working_label(t, fold)));
    }
    steps
}

/// A command's dot: blue and pulsing while it runs, green once it is done, amber when it ended
/// badly, red when it could not run.
fn exec_node(e: &Exec, working: Option<f32>) -> Node {
    match &e.state {
        ExecState::Running => Node { colour: theme::INFO, pulse: Some(working.unwrap_or(0.0)) },
        ExecState::Done { exit: Some(0) | None, .. } => Node::still(theme::OK),
        ExecState::Done { .. } => Node::still(theme::WARN),
        ExecState::Failed(_) => Node::still(theme::ERR),
        ExecState::Typed => Node::still(theme::TEXT_3),
    }
}

/// 주의 / 위험 tag on a command card (read-only commands get none).
fn risk_badge<'a>(r: Risk) -> El<'a> {
    let (c, label) = match r {
        Risk::Low => return Space::new().into(),
        Risk::Mid => (theme::WARN, tr("주의")),
        Risk::High => (theme::ERR_TX, tr("위험")),
    };
    container(text(label).size(10).color(c))
        .padding([1, 6])
        .style(move |_| container::Style {
            background: Some(Background::Color(alpha(c, 0.15))),
            border: Border { color: alpha(c, 0.25), width: 1.0, radius: 4.0.into() },
            ..Default::default()
        })
        .into()
}

/// A leading `# …` comment line describes the command.
fn describe(code: &str) -> (Option<String>, String) {
    let mut lines = code.lines();
    match lines.next() {
        Some(first) if first.trim_start().starts_with('#') && !first.trim_start().starts_with("#!") => {
            let rest: Vec<&str> = lines.collect();
            (Some(first.trim_start().trim_start_matches('#').trim().to_string()), rest.join("\n"))
        }
        _ => (None, code.to_string()),
    }
}

fn command_card<'a>(tab: &'a Tab, index: usize, lang: String, code: String, closed: bool, guard: bool) -> El<'a> {
    let shell = assist::is_shell(&lang);
    let (desc, body) = describe(&code);
    let cmd = assist::command_text(&body);
    let r = assist::risk(&cmd);
    let bracketed = match &tab.phase {
        Phase::Live(s) => {
            s.term().lock().mode().contains(coshell_term::alacritty_terminal::term::TermMode::BRACKETED_PASTE)
        }
        _ => false,
    };
    let live = !tab.exited && matches!(tab.phase, Phase::Live(_));
    let can_run = shell && closed && live && assist::insert_bytes(&cmd, bracketed).is_some();
    let confirming = shell && tab.chat.run_confirm.as_deref() == Some(cmd.as_str()) && !tab.chat.is_streaming();
    let multiline_blocked = shell && cmd.contains('\n') && !bracketed;
    let placeholder = shell && assist::has_placeholder(&cmd);
    let insert = shell && closed && live && !multiline_blocked;
    let mut col = column![].spacing(8);
    let badge = if shell { risk_badge(r) } else { Space::new().into() };
    if desc.is_some() || (shell && r != Risk::Low) {
        col = col.push(
            row![
                container(text(desc.unwrap_or_default()).size(11).color(theme::TEXT_2).wrapping(text::Wrapping::None)).width(Length::Fill).clip(true),
                badge
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
    }
    let mut actions = row![].spacing(4).align_y(Alignment::Center);
    if confirming {
        actions = actions.push(
            button(text(tr("취소")).size(11)).padding([4, 8]).on_press(Message::AiRunCancel(tab.id)).style(|_, st| button::Style {
                background: Some(Background::Color(theme::BG_3)),
                text_color: if matches!(st, button::Status::Hovered) { theme::TEXT } else { theme::SLATE_300 },
                border: Border { radius: 6.0.into(), ..Default::default() },
                ..Default::default()
            }),
        );
    } else {
        actions = actions
            .push(tip(card_btn(crate::icons::tinted(&COPY, 12.0, theme::TEXT_2), Some(Message::AiCopy(cmd.clone()))).padding(6), tr("복사"), iced::widget::tooltip::Position::Top))
            .push(tip(
                card_btn(crate::icons::tinted(&PENCIL, 12.0, theme::TEXT_2), insert.then(|| Message::TermInsert(cmd.clone()))).padding(6),
                tr("터미널 입력창에 붙여넣기 (수정 후 실행)"),
                iced::widget::tooltip::Position::Top,
            ));
    }
    actions = actions.push(run_button(tab, index, &cmd, can_run && !placeholder, multiline_blocked, placeholder, guard));
    col = col.push(row![cmd_line(&cmd), actions].spacing(8).align_y(Alignment::Center));
    if confirming {
        let msg = if tab.env == crate::hosts::Env::Prod {
            tf("운영 서버({0})에 영향을 줄 수 있는 명령어입니다. 실행하시겠습니까?", &[&tab.display_name()])
        } else {
            tr("되돌리기 어려운 명령어입니다. 실행하시겠습니까?").to_string()
        };
        col = col.push(container(text(msg).size(11).color(alpha(theme::WARN, 0.9))).padding([6, 10]).width(Length::Fill).style(|_| container::Style {
            background: Some(Background::Color(alpha(theme::WARN_500, 0.1))),
            border: Border { color: alpha(theme::WARN_500, 0.2), width: 1.0, radius: crate::ui::R_CONTROL.into() },
            ..Default::default()
        }));
    }
    let border = if confirming {
        alpha(theme::WARN_500, 0.5)
    } else {
        theme::LINE
    };
    container(col).padding(10).width(Length::Fill).style(cmd_card_style(border)).into()
}

/// Run = insert + Enter. A risky command first turns the button into "click again to run".
#[allow(clippy::too_many_arguments)]
fn run_button<'a>(tab: &'a Tab, index: usize, cmd: &str, enabled: bool, multiline_blocked: bool, placeholder: bool, guard: bool) -> El<'a> {
    // While a reply is still coming in, or a command is running, there is nothing to press yet
    // (the assistant may be about to run this very command).
    if tab.chat.is_streaming() {
        return Space::new().into();
    }
    let msg = enabled.then(|| Message::AiRun(tab.id, index, cmd.to_string()));
    if enabled && tab.chat.run_confirm.as_deref() == Some(cmd) {
        let label = if tab.env == crate::hosts::Env::Prod { tr("운영 실행") } else { tr("한 번 더 눌러 실행") };
        let b = button(text(label).size(11).font(SEMIBOLD)).padding([4, 8]).on_press_maybe(msg).style(|_, st| button::Style {
            background: Some(Background::Color(if matches!(st, button::Status::Hovered) { theme::WARN } else { theme::WARN_500 })),
            text_color: theme::ON_ACCENT,
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        });
        return container(b).id(RUN_BTN).into();
    }
    let tip_text = if placeholder {
        tr("<…> 부분을 실제 값으로 바꿔야 실행할 수 있습니다. 복사해서 고쳐 쓰세요")
    } else if multiline_blocked {
        tr("여러 줄은 복사해서 사용")
    } else if assist::run_needs_confirm(cmd, tab.env == crate::hosts::Env::Prod && guard) {
        tr("실행 (확인 후)")
    } else {
        tr("실행")
    };
    let on = msg.is_some();
    let b = button(
        row![iced::widget::text("▶").size(9), text(tr("실행")).size(11).font(crate::ui::MEDIUM)].spacing(4).align_y(Alignment::Center),
    )
    .padding([4, 10])
    .on_press_maybe(msg)
    .style(move |_, st| {
        let hover = matches!(st, button::Status::Hovered | button::Status::Pressed) && on;
        button::Style {
            background: Some(Background::Color(if hover { theme::ACCENT } else { alpha(theme::ACCENT, if on { 0.15 } else { 0.06 }) })),
            text_color: if hover { theme::ON_ACCENT } else if on { theme::ACCENT_TX } else { alpha(theme::ACCENT_TX, 0.4) },
            border: Border { color: alpha(theme::ACCENT, 0.3), width: 1.0, radius: 6.0.into() },
            ..Default::default()
        }
    });
    container(tip(b, tip_text, iced::widget::tooltip::Position::Top)).id(RUN_BTN).into()
}

fn error_card<'a>(id: TabId, e: &'a str) -> El<'a> {
    container(
        column![
            plain(e, crate::fonts::SANS, 12.0, 17.0, theme::ERR_TX),
            row![btn(tr("다시 시도"), Btn::Plain, Some(Message::AiRetry(id))), btn(tr("AI 설정"), Btn::Ghost, Some(Message::AiSettingsOpen))]
                .spacing(6),
        ]
        .spacing(8),
    )
    .padding(12)
    .style(|_| container::Style {
        background: Some(Background::Color(alpha(theme::ERR, 0.06))),
        border: Border { color: alpha(theme::ERR, 0.45), width: 1.0, radius: crate::ui::R_CARD.into() },
        ..Default::default()
    })
    .into()
}

/// One card: optional attachment, the text box, then `Return ↵ 전송 · ☑ 컨텍스트 연동 · send`.
// ------------------------------------------------------------------ settings

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AuthChoice(AuthStyle, Format);
impl std::fmt::Display for AuthChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match (self.0, self.1) {
            (AuthStyle::Auto, Format::Anthropic) => tr("기본 (x-api-key 헤더)"),
            (AuthStyle::Auto, Format::OpenAi) => tr("기본 (Authorization: Bearer)"),
            (AuthStyle::Bearer, _) => "Authorization: Bearer",
            (AuthStyle::Header, _) => tr("헤더 이름 지정"),
            (AuthStyle::None, _) => tr("보내지 않음"),
        })
    }
}

/// Multi-line field of the advanced section.
fn adv_editor<'a>(content: &'a text_editor::Content, placeholder: &'a str, on: fn(text_editor::Action) -> Message) -> El<'a> {
    iced::widget::text_editor(content)
        .placeholder(placeholder)
        .on_action(on)
        .font(crate::fonts::MONO)
        .size(11.5)
        .height(ADV_EDITOR_H)
        .padding(8)
        .style(|_, st| text_editor::Style {
            background: Background::Color(theme::BG_0),
            border: Border {
                color: if matches!(st, text_editor::Status::Focused { .. }) { alpha(theme::ACCENT, 0.7) } else { theme::LINE_2 },
                width: 1.0,
                radius: crate::ui::R_CONTROL.into(),
            },
            placeholder: theme::TEXT_3,
            value: theme::TEXT,
            selection: alpha(theme::ACCENT, 0.35),
        })
        .into()
}

/// Paths, auth, headers and parameters for proxies and compatible services (both formats).
fn advanced(s: &Settings) -> El<'_> {
    use crate::app::AdvField;
    let p = s.profile();
    let a = &p.advanced;
    let count = usize::from(!a.chat_path.is_empty())
        + usize::from(!a.models_path.is_empty())
        + usize::from(a.auth != AuthStyle::Auto)
        + a.headers.len()
        + usize::from(a.max_tokens.is_some())
        + usize::from(a.temperature.is_some())
        + usize::from(!a.anthropic_version.is_empty())
        + usize::from(!a.extra_body.is_empty());
    let title = if count > 0 { tf("고급 설정 ({0})", &[&count]) } else { tr("고급 설정").to_string() };
    let toggle = button(
        row![crate::icons::tinted(if s.advanced_open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }, 10.0, theme::TEXT_3), text(title).size(12).color(theme::TEXT_2)]
            .spacing(6)
            .align_y(Alignment::Center),
    )
    .padding([4, 0])
    .style(crate::ui::btn_style(Btn::Ghost))
    .on_press(Message::AiSettingsAdvanced);
    if !s.advanced_open {
        return column![toggle, muted(tr("프록시·호환 서버용: 요청 경로, 키 전달 방식, 추가 헤더, 최대 토큰, temperature, 추가 JSON"))].spacing(2).into();
    }
    let label = |t: &str| text(t.to_string()).size(11.5).color(theme::TEXT_2);
    let input = |placeholder: &str, value: &str, f: AdvField| {
        text_input(placeholder, value)
            .on_input(move |v| Message::AiSettingsAdv(f, v))
            .font(crate::fonts::MONO)
            .size(12)
            .padding([6, 10])
            .style(input_style)
    };
    let default_chat = match p.format {
        Format::Anthropic => "/v1/messages",
        Format::OpenAi => "/v1/chat/completions",
    };
    let auths: Vec<AuthChoice> = AuthStyle::ALL.iter().map(|&x| AuthChoice(x, p.format)).collect();
    let mut auth_row = row![
        pick_list(auths, Some(AuthChoice(a.auth, p.format)), |c: AuthChoice| Message::AiSettingsAuth(c.0))
            .text_size(12)
            .padding([5, 8])
            .style(crate::ui::pick_style)
            .menu_style(crate::ui::menu_style)
    ]
    .spacing(8);
    if a.auth == AuthStyle::Header {
        auth_row = auth_row.push(input(tr("예: api-key"), &a.auth_header, AdvField::AuthHeader));
    }
    let mut col = column![
        toggle,
        row![
            column![label(tr("채팅 요청 경로")), input(default_chat, &a.chat_path, AdvField::ChatPath)].spacing(4).width(Length::Fill),
            column![label(tr("모델 목록 경로")), input("/v1/models", &a.models_path, AdvField::ModelsPath)].spacing(4).width(Length::Fill),
        ]
        .spacing(10),
        muted(tr("Base URL 뒤에 붙습니다. http(s)://로 시작하면 그 주소를 그대로 씁니다 (예: Azure ?api-version=…).")),
        mono(format!("GET {}", models_url(p)), 10.5, theme::TEXT_3),
        label(tr("API 키 전달 방식")),
        auth_row,
        label(tr("추가 헤더")),
        adv_editor(&s.adv.headers, "HTTP-Referer: https://example.com\nX-Title: CoShell", Message::AiSettingsHeaders),
        muted(tr("한 줄에 ‘이름: 값’ 하나씩. 파일에 그대로 저장되니 키는 위 API 키 칸에 넣으세요.")),
        row![
            column![label(tr("최대 토큰")), input("4096", &s.adv.max_tokens, AdvField::MaxTokens)].spacing(4).width(Length::Fill),
            column![label("temperature"), input(tr("모델 기본값"), &s.adv.temperature, AdvField::Temperature)].spacing(4).width(Length::Fill),
        ]
        .spacing(10),
    ]
    .spacing(6);
    if p.format == Format::Anthropic {
        col = col.push(label("anthropic-version")).push(input("2023-06-01", &a.anthropic_version, AdvField::AnthropicVersion));
    }
    col = col
        .push(label(tr("추가 요청 JSON")))
        .push(adv_editor(&s.adv.extra, "{\"top_p\": 0.9}", Message::AiSettingsExtra))
        .push(muted(tr("요청 본문에 합쳐집니다. 같은 키는 이 값이 이깁니다 (예: thinking, reasoning_effort).")));
    if let Some(e) = &s.adv.error {
        col = col.push(text(format!("✗ {e}")).size(11.5).color(theme::ERR_TX));
    }
    col.into()
}

fn key_status_text(s: &Settings) -> (String, Color) {
    match s.key_status.get(s.selected).copied().unwrap_or(KeySource::None) {
        KeySource::Keychain => (tr("키체인에 저장됨").into(), theme::OK),
        KeySource::Env => (tr("환경 변수에서 읽음 (읽기 전용)").into(), theme::TEXT_2),
        KeySource::None if s.profile().is_local() => (tr("키 없음 · 로컬 서버는 선택 사항").into(), theme::TEXT_3),
        KeySource::None => (tr("키 없음").into(), theme::WARN),
    }
}

/// The AI page of the settings dialog. Saved with the dialog's own Save button.
/// A row of the AI form: a label against its control, as in the other dialogs.
fn field<'a>(label: &str, control: El<'a>) -> El<'a> {
    crate::form::field(AI_LABEL_W, label, control)
}

/// Something under a control of the AI form (a note, a status line).
fn note<'a>(content: El<'a>) -> El<'a> {
    crate::form::under(AI_LABEL_W, content)
}

pub fn settings_page(s: &Settings) -> El<'_> {
    let p = s.profile();
    let list = s.draft.profiles.iter().enumerate().fold(column![muted(tr("AI 프로필"))].spacing(4), |col, (i, prof)| {
        let sel = i == s.selected;
        let using = prof.id == s.draft.active;
        col.push(
            button(
                column![
                    row![text(prof.name.clone()).size(12.5), if using { text(tr("사용 중")).size(10).color(theme::ACCENT) } else { text("") }]
                        .spacing(6),
                    text(prof.format.label()).size(10.5).color(theme::TEXT_3),
                ]
                .spacing(1),
            )
            .width(Length::Fill)
            .padding([7, 10])
            .on_press(Message::AiSettingsSelect(i))
            .style(move |_, st| iced::widget::button::Style {
                background: Some(Background::Color(if sel || matches!(st, iced::widget::button::Status::Hovered) {
                    theme::BG_3
                } else {
                    Color::TRANSPARENT
                })),
                text_color: theme::TEXT,
                border: Border { radius: crate::ui::R_CONTROL.into(), ..Default::default() },
                ..Default::default()
            }),
        )
    });
    let list = list.push(crate::ui::icon_text_btn(&PLUS, tr("프로필 추가"), Btn::Ghost, Some(Message::AiSettingsAdd)));

    let (key_text, key_color) = key_status_text(s);
    let formats = [FormatChoice(Format::Anthropic), FormatChoice(Format::OpenAi)];
    let mut model_row = row![
        text_input("model id", &p.model).on_input(Message::AiSettingsModel).font(crate::fonts::MONO).size(12).padding([6, 10]).style(input_style),
        btn(if s.busy { tr("불러오는 중…") } else { tr("목록 불러오기") }, Btn::Plain, (!s.busy).then_some(Message::AiSettingsFetch(false))),
    ]
    .spacing(8);
    if !s.models.is_empty() {
        let sel = s.models.iter().find(|m| **m == p.model).cloned();
        model_row = model_row.push(pick_list(s.models.clone(), sel, Message::AiSettingsModel).text_size(12).padding([5, 8]).style(crate::ui::pick_style).menu_style(crate::ui::menu_style));
    }
    let status: El<'_> = match &s.status {
        Some(Ok(m)) => row![crate::icons::tinted(&CHECK, 12.0, theme::OK), text(m.clone()).size(11.5).color(theme::OK)].spacing(5).align_y(Alignment::Center).into(),
        Some(Err(e)) => row![crate::icons::tinted(&X, 12.0, theme::ERR_TX), text(e.clone()).size(11.5).color(theme::ERR_TX)].spacing(5).align_y(Alignment::Center).into(),
        None => Space::new().into(),
    };
    let form = column![
        field(tr("이름"), text_input("", &p.name).on_input(Message::AiSettingsName).size(12.5).padding([6, 10]).style(input_style).into()),
        field(
            tr("API 형식"),
            pick_list(formats, Some(FormatChoice(p.format)), |f: FormatChoice| Message::AiSettingsFormat(f.0))
                .text_size(12)
                .padding([6, 10])
                .width(Length::Fill)
                .style(crate::ui::pick_style)
                .menu_style(crate::ui::menu_style)
                .into()
        ),
        note(muted(match p.format {
            Format::Anthropic => tr("Claude와 Anthropic 호환 서버 (DeepSeek, 프록시 등)"),
            Format::OpenAi => tr("OpenAI, Ollama, vLLM, LiteLLM, OpenRouter, Azure 등 호환 서버"),
        })),
        field(
            "Base URL",
            text_input(p.format.default_base(), &p.base_url).on_input(Message::AiSettingsBase).font(crate::fonts::MONO).size(12).padding([6, 10]).style(input_style).into()
        ),
        note(mono(format!("POST {}", chat_url(p)), 10.5, theme::TEXT_3)),
        field(tr("API 키"), row![
            text_input(tr("새 키 입력 (화면에 다시 표시되지 않음)"), s.key_input.as_str())
                .on_input(Message::AiSettingsKey)
                .on_submit(Message::AiSettingsSaveKey)
                .secure(true)
                .font(crate::fonts::MONO)
                .size(12)
                .padding([6, 10])
                .style(input_style),
            btn(tr("키 저장"), Btn::Plain, (!s.key_input.is_empty()).then_some(Message::AiSettingsSaveKey)),
            btn(tr("키 삭제"), Btn::Ghost, (s.key_status.get(s.selected) == Some(&KeySource::Keychain)).then_some(Message::AiSettingsDeleteKey)),
        ]
        .spacing(8)
        .into()),
        note(text(key_text).size(11.5).color(key_color).into()),
        field(tr("모델"), model_row.into()),
        note(
            row![btn(tr("연결 테스트"), Btn::Plain, (!s.busy).then_some(Message::AiSettingsFetch(true))), status]
                .spacing(10)
                .align_y(Alignment::Center)
                .into()
        ),
        Space::new().height(4),
        advanced(s),
    ]
    .spacing(8);

    let actions = row![
        btn(tr("이 프로필 사용"), Btn::Ghost, (p.id != s.draft.active).then_some(Message::AiSettingsUse)),
        btn(tr("프로필 삭제"), Btn::Ghost, (s.draft.profiles.len() > 1).then_some(Message::AiSettingsRemove)),
    ]
    .spacing(8);

    column![
        row![ai_tile(), text(tr("AI 연결 설정")).size(14).font(SEMIBOLD)].spacing(10).align_y(Alignment::Center),
        row![
            container(crate::ui::scroll(list)).width(190).height(Length::Fill),
            column![container(crate::ui::scroll(container(form).padding(Padding::ZERO.right(12.0)))).height(Length::Fill), actions].spacing(8).width(Length::Fill),
        ]
        .spacing(18)
        .height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}
