//! The AI conversation (shown on the chat sheet over the terminal) and the AI settings dialog.

use crate::i18n::{tf, tr};
use coshell_ai::profile::KeySource;
use coshell_ai::{AuthStyle, Format, Role, chat_url, models_url};
use iced::widget::text::Span;
use iced::widget::text_editor;
use iced::widget::{Space, button, column, container, row, span, text};
use iced::{Alignment, Background, Border, Color, Font, Length, Padding};

use crate::ai::{Exec, ExecState, Settings, Turn};
use crate::app::{AiPick, CoShell, Message, Phase, Tab, TabId};
use crate::assist::{self, Agent, Risk, Segment};
use crate::context_menu::ContextMenu;
use crate::theme::{self, alpha};
use crate::icons::{CHECK, CHEVRON_DOWN, CHEVRON_RIGHT, COPY, PAPERCLIP, PENCIL, PLUS, X};
use crate::selectable::Selectable;
use crate::controls::{Size, code_field, picker};
use crate::ui::{Btn, El, SEMIBOLD, btn, mono, muted, tip};

/// The first code block's run button (tests click it by this id).
pub const RUN_BTN: &str = "ai-run";

/// The AI settings form's label column.
const AI_LABEL_W: f32 = 70.0;
/// Height of the multi-line fields in the AI advanced settings.
const ADV_EDITOR_H: f32 = 64.0;
/// Output of a command the assistant ran scrolls beyond this.
const EXEC_OUTPUT_MAX_H: f32 = 240.0;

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
    let title: String = coshell_ai::redact::mask(&tab.title).0.chars().filter(|c| !c.is_control() && *c != '"').take(TITLE_MAX).collect();
    if !title.trim().is_empty() {
        label.push_str(&format!(", terminal title \"{}\"", title.trim()));
    }
    label
}

/// The profile in use, as a small badge that opens the list of profiles.
pub(crate) fn profile_pick(app: &CoShell, bare: bool) -> El<'_> {
    let ai = &app.ai;
    let active = ai.active();
    let open = app.pick_menu == Some(AiPick::Profile);
    let mut rows: Vec<El<'_>> = ai
        .store
        .profiles
        .iter()
        .map(|p| pick_row(p.name.clone(), Some(p.model.clone()), theme::text(), p.id == active.id, Message::AiProfile(p.id.clone())))
        .collect();
    rows.push(pick_rule());
    rows.push(pick_row(tr("AI 설정").into(), None, theme::text_2(), false, Message::AiSettingsOpen));
    let chip = pick_chip(active.name.clone(), if bare { theme::text_2() } else { theme::text() }, open, AiPick::Profile);
    ContextMenu::new(chip, Message::AiPickMenu(Some(AiPick::Profile)), Message::AiPickMenu(None))
        .menu(open.then(|| crate::controls::menu_card(PICK_MENU_W, rows)))
        .drop_down()
        .into()
}

/// The status bar's pickers' text and room around it.
const PICK_TEXT: f32 = theme::FS_S;
/// Every picker's menu is the same width, whatever its choices are called.
const PICK_MENU_W: f32 = 236.0;

/// A picker that reads like the status bar's other figures: the current value with a
/// small chevron (it opens a menu), and a faint ground under the pointer and while open.
fn pick_chip<'a>(label: String, ink: Color, open: bool, pick: AiPick) -> El<'a> {
    let face = row![
        text(label).size(PICK_TEXT).color(ink).wrapping(iced::widget::text::Wrapping::None),
        crate::icons::tinted(&CHEVRON_DOWN, 9.0, if open { ink } else { theme::text_3() }),
    ]
    .spacing(3)
    .align_y(Alignment::Center);
    button(container(face).center_y(Length::Fill)).height(crate::ui::BAR_H).padding([0, 6]).on_press(Message::AiPickMenu(Some(pick))).style(crate::ui::row_style(open, 5.0)).into()
}

/// One choice in a picker's menu: its name, one line of what it means, and a check
/// where it is in use. Tall enough that the pointer does not have to aim.
fn pick_row<'a>(label: String, hint: Option<String>, ink: Color, current: bool, msg: Message) -> El<'a> {
    // The check and the empty slot beside it hold the labels in one column.
    let mark: El<'a> = container(if current { crate::icons::tinted(&CHECK, 12.0, ink) } else { Space::new().width(12).into() })
        .padding([2, 0])
        .into();
    let mut body = column![text(label).size(13.0).font(if current { crate::ui::MEDIUM } else { crate::fonts::SANS }).color(ink)].spacing(2);
    if let Some(hint) = hint {
        body = body.push(text(hint).size(11.0).color(theme::text_3()).wrapping(iced::widget::text::Wrapping::None));
    }
    button(row![mark, body].spacing(8).align_y(Alignment::Start))
        .width(Length::Fill)
        .padding([6, 10])
        .on_press(msg)
        .style(crate::controls::menu_row_style)
        .into()
}

/// The hairline between a picker's choices and a footer link.
fn pick_rule<'a>() -> El<'a> {
    container(crate::ui::rule(true)).padding(Padding { top: 4.0, right: 2.0, bottom: 4.0, left: 2.0 }).into()
}

/// The mode picker, found on screen by tests.
pub const MODE_PICK: &str = "ai-mode";

/// The modes on offer, on any server.
pub(crate) fn agent_choices() -> Vec<Agent> {
    vec![Agent::Manual, Agent::Auto, Agent::Full]
}

impl std::fmt::Display for Agent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Agent::Manual => tr("수동"),
            Agent::Auto => tr("자동"),
            Agent::Full => tr("완전 허용"),
        })
    }
}

/// How much the assistant may do by itself in `tab`, as a small badge that opens the choices.
pub(crate) fn mode_pick<'a>(app: &CoShell, tab: &Tab, bare: bool) -> El<'a> {
    let id = tab.id;
    // How much the assistant may do by itself here: nothing, all but destructive commands, or (this tab only) everything.
    let mode = app.agent_mode(tab);
    let full = mode == Agent::Full;
    let open = app.pick_menu == Some(AiPick::Mode);
    let rows: Vec<El<'a>> = agent_choices()
        .into_iter()
        .map(|m| pick_row(m.to_string(), Some(mode_hint(m).to_string()), if m == Agent::Full { theme::warn() } else { theme::text() }, m == mode, Message::AiMode(id, m)))
        .collect();
    let chip = pick_chip(mode.to_string(), if full { theme::warn() } else if bare { theme::text_2() } else { theme::text() }, open, AiPick::Mode);
    container(
        ContextMenu::new(chip, Message::AiPickMenu(Some(AiPick::Mode)), Message::AiPickMenu(None))
            .menu(open.then(|| crate::controls::menu_card(PICK_MENU_W, rows)))
            .drop_down(),
    )
    .id(iced::widget::Id::new(MODE_PICK))
    .into()
}

/// What each mode means, spelled out so the choice need not be remembered.
fn mode_hint(mode: Agent) -> &'static str {
    match mode {
        Agent::Manual => tr("제안만 하고 실행은 내가 합니다"),
        Agent::Auto => tr("변경은 바로 실행, 삭제·전송·운영 서버는 확인"),
        Agent::Full => tr("변경·삭제까지 모두 자동 실행"),
    }
}

/// Where the line about to be typed goes: the environment (production with its safety lock)
/// and the route to the server.
pub(crate) fn where_to<'a>(app: &'a CoShell, tab: &'a Tab, compact: bool) -> Vec<El<'a>> {
    let mut out: Vec<El<'a>> = Vec::new();
    if tab.env == crate::hosts::Env::Prod {
        out.push(crate::ui::guard_chip(app));
    } else if let Some(c) = theme::env(tab.env) {
        out.push(text(tab.env.label()).size(PICK_TEXT).font(crate::ui::MEDIUM).color(c).into());
    }
    if tab.route.len() > 1 {
        // Hop labels are `user@host[:port]`: the hosts are enough to see the way in.
        let hops: Vec<&str> = tab.route.iter().map(|h| h.rsplit('@').next().unwrap_or(h)).collect();
        let way = format!("{} → {}", tr("내 PC"), hops.join(" → "));
        let count = tf("경유 {0}", &[&(tab.route.len() - 1)]);
        // The status bar has room for the count; the way itself is in its tooltip.
        out.push(if compact {
            crate::ui::tip(text(count).size(theme::FS_S).color(theme::text_2()), way, iced::widget::tooltip::Position::Top)
        } else {
            crate::ui::tip(
                text(way).size(theme::FS_XS).font(crate::fonts::mono()).color(theme::text_3()).wrapping(iced::widget::text::Wrapping::None),
                count,
                iced::widget::tooltip::Position::Top,
            )
        });
    }
    out
}

/// What the assistant may do by itself here, and which model answers.
pub(crate) fn ai_picks<'a>(app: &'a CoShell, tab: &'a Tab, bare: bool) -> [El<'a>; 2] {
    [mode_pick(app, tab, bare), profile_pick(app, bare)]
}

/// Under the dock. The dock is kept bare: all of this lives in the status bar. Only an attached
/// piece of output (it goes with the question) is said here, and the rest too when the status
/// bar is hidden, so that nothing becomes unreachable.
pub(crate) fn dock_tools<'a>(app: &'a CoShell, tab: &'a Tab) -> Option<El<'a>> {
    let id = tab.id;
    let bar = app.settings.statusbar_open;
    if bar && tab.chat.attachment.is_none() {
        return None;
    }
    let mut tools = row![].spacing(8).align_y(Alignment::Center);
    if !bar {
        tools = tools.extend(where_to(app, tab, false));
    }
    // What is attached (from ⌘K, or a block's own button), and a way to take it off.
    if let Some(a) = &tab.chat.attachment {
        let masked = if a.secrets > 0 { tf(" · 마스킹 {0}", &[&a.secrets]) } else { String::new() };
        tools = tools.push(
            row![
                chip(format!("{}{masked}", a.label)),
                crate::ui::close_btn(Message::AiDetach(id)),
            ]
            .align_y(Alignment::Center),
        );
    }
    if !bar {
        tools = tools.push(Space::new().width(Length::Fill)).extend(ai_picks(app, tab, false));
    }
    Some(container(tools).padding(Padding { top: 8.0, right: 4.0, bottom: 0.0, left: 4.0 }).into())
}

/// The conversation as pieces of the terminal's stream, each with its anchor (`stream::order`
/// puts them between the blocks): every question in a box, what the assistant said, each
/// command it suggests, and what it is doing now. A command it ran is the terminal's own
/// block; only when that block is not on screen (`visible` says no) does its saved result
/// stand in for it.
pub(crate) fn pieces<'a>(tab: &'a Tab, guard: bool, fold: f32, visible: &dyn Fn(u64) -> bool) -> Vec<(u64, El<'a>)> {
    let chat = &tab.chat;
    let newest = chat.turns.iter().rposition(|t| !t.hidden && t.role == Role::Assistant);
    let mut out = Vec::new();
    for (i, t) in chat.turns.iter().enumerate().filter(|(_, t)| !t.hidden) {
        match t.role {
            Role::User => out.push((t.anchor, user_turn(t))),
            Role::Assistant => {
                let working = newest == Some(i) && chat.is_working();
                reply_pieces(tab, i, t, working.then_some(fold), guard, visible, &mut out);
            }
        }
    }
    if let Some(e) = &chat.error {
        out.push((tab.next_seq, under_margin(error_card(tab.id, e))));
    }
    out
}

/// A reply's pieces, in the order it gave them. Text before a command it ran sits before that
/// command's block, text after it after.
fn reply_pieces<'a>(tab: &'a Tab, index: usize, t: &'a Turn, working: Option<f32>, guard: bool, visible: &dyn Fn(u64) -> bool, out: &mut Vec<(u64, El<'a>)>) {
    let mut at = t.anchor;
    let mut said: Vec<String> = Vec::new();
    let flush = |said: &mut Vec<String>, at: u64, out: &mut Vec<(u64, El<'a>)>| {
        if !said.is_empty() {
            out.push((at, said_piece(prose(&said.join("\n\n")))));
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
                let cmd = assist::command_text(&code);
                match t.execs.iter().enumerate().rev().find(|(_, e)| e.cmd == cmd) {
                    Some((j, e)) => {
                        let here = e.seq.unwrap_or(at);
                        flush(&mut said, here, out);
                        if !e.seq.is_some_and(visible) {
                            out.push((here, exec_panel(tab, index, j, e)));
                        }
                        at = e.seq.map_or(at, |s| s + 1);
                    }
                    None => {
                        flush(&mut said, at, out);
                        out.push((at, under_margin(command_card(tab, index, lang, code, closed, guard))));
                    }
                }
            }
        }
    }
    flush(&mut said, at, out);
    if t.stopped {
        out.push((at, said_piece(muted(tr("응답을 중지했습니다")))));
    }
    // A running command whose block is on screen says so itself.
    let block_says = t.execs.iter().any(|e| e.state == ExecState::Running && e.seq.is_some_and(visible));
    if let Some(fold) = working.filter(|_| !block_says) {
        out.push((at, said_piece(working_label(t, tab.chat.agent_steps(), fold))));
    }
}

/// Something the assistant says in the stream: its mark in the margin, then the words.
fn said_piece<'a>(content: El<'a>) -> El<'a> {
    crate::ui::gutter_row(Space::new(), Color::TRANSPARENT, content)
}

/// A piece with nothing of its own in the margin (a suggested command, an error).
fn under_margin<'a>(content: El<'a>) -> El<'a> {
    crate::ui::gutter_row(Space::new(), Color::TRANSPARENT, content)
}

/// What the assistant is doing in `tab` right now, if anything (for the strip over the dock).
pub(crate) fn working_now<'a>(tab: &Tab, fold: f32) -> Option<El<'a>> {
    let t = tab.chat.turns.iter().rev().find(|t| !t.hidden && t.role == Role::Assistant)?;
    tab.chat.is_working().then(|| working_label(t, tab.chat.agent_steps(), fold))
}

/// What the working reply is doing, with dots that count up as the fold turns.
/// Nothing limits how many commands one question may take, so the count is said: a run that
/// goes round in circles shows as a number that keeps growing.
fn working_label<'a>(t: &Turn, steps: usize, fold: f32) -> El<'a> {
    let doing = if t.execs.iter().any(|e| e.state == ExecState::Running) {
        tr("명령 실행 중")
    } else if t.text.trim().is_empty() {
        tr("생각 중")
    } else {
        tr("답변 작성 중")
    };
    let dots = ".".repeat(1 + (fold / WORKING_DOT_SECS) as usize % 3);
    let count = if steps >= 2 { format!("  {}", tf("명령 {0}개 실행함", &[&steps])) } else { String::new() };
    text(format!("{doing}{dots}{count}")).size(theme::FS_S).color(theme::text_3()).into()
}

/// The AI page's mark: a speech bubble on a plain tile.
fn ai_tile<'a>() -> El<'a> {
    container(crate::icons::tinted(&crate::icons::CHAT, 14.0, theme::text()))
        .center(24)
        .style(|_| container::Style {
            background: Some(Background::Color(theme::chip())),
            border: Border { radius: theme::R_M.into(), color: theme::line_2(), width: 1.0 },
            ..Default::default()
        })
        .into()
}

/// How long each of the working label's dots lasts.
/// The clock that counts the dots after the "working" line wraps here (seconds): a whole number of
/// one-two-three dot rounds, so the count does not skip at the wrap.
pub const CYCLE_SECS: f32 = 2.7;
const WORKING_DOT_SECS: f32 = 0.45;

pub(crate) fn welcome(tab: &Tab) -> El<'_> {
    column![
        text(tf("{0}에 대해서 물어보세요", &[&tab.custom_name.as_deref().unwrap_or(&tab.name)])).size(theme::FS_M).color(theme::text_2()),
        muted(tr("터미널 출력은 직접 첨부할 때만 전송됩니다")),
    ]
    .spacing(2)
    .into()
}

/// An attachment's label, marked with a paperclip.
fn chip<'a>(label: String) -> El<'a> {
    container(row![crate::icons::tinted(&PAPERCLIP, 11.0, theme::text_2()), text(label).size(theme::FS_S).color(theme::text_2())].spacing(6).align_y(Alignment::Center))
        .padding([2, 8])
        .style(|_| container::Style {
            background: Some(Background::Color(theme::bg_0())),
            border: Border { color: theme::line(), width: 1.0, radius: theme::R_M.into() },
            ..Default::default()
        })
        .into()
}

type Spans<'a> = Vec<Span<'a, (), Font>>;

/// Text the reader can drag over and copy (⌘C), one span list per line.
fn selectable<'a>(lines: Vec<Spans<'a>>, font: Font, size: f32, line_height: f32) -> El<'a> {
    Selectable::new(lines, Message::AiCopy).font(font).size(size).line_height(line_height).selection(alpha(theme::accent(), 0.35)).into()
}

/// Plain `s` in one colour, selectable.
fn plain<'a>(s: &str, font: Font, size: f32, line_height: f32, color: Color) -> El<'a> {
    selectable(s.lines().map(|l| vec![span(l.to_string()).color(color)]).collect(), font, size, line_height)
}

/// Monospace output, selectable.
fn mono_sel<'a>(s: &str, size: f32, color: Color) -> El<'a> {
    plain(s, crate::fonts::mono(), size, crate::ui_term::output_line_h(), color)
}

fn user_turn(t: &Turn) -> El<'_> {
    let mut col = column![].spacing(6);
    if let Some(a) = &t.attachment {
        col = col.push(chip(a.to_string()));
    }
    col = col.push(plain(&t.text, BOLD, QUESTION_TEXT, (QUESTION_TEXT * 1.55).round(), theme::slate_100()));
    // A question: the `#` that asked it in the margin, the words in the interface's face.
    let mark = container(text("#").size(QUESTION_TEXT).font(crate::fonts::code(iced::font::Weight::Bold)).color(theme::accent_hi())).center_y((QUESTION_TEXT * 1.55).round());
    container(crate::ui::gutter_row(mark, Color::TRANSPARENT, col)).padding(Padding::ZERO.top(8.0)).into()
}

/// Size of a question's words: a step above the replies under it.
const QUESTION_TEXT: f32 = theme::FS_L;

const BOLD: Font = Font { weight: iced::font::Weight::Semibold, ..crate::fonts::SANS };

/// Reserve warning ink for explicit cautions, including in capacity reports.
fn warn_bold(s: &str) -> bool {
    ["경고", "주의", "위험"].iter().any(|w| s.contains(w))
}

/// One line of Markdown inline text: `code` and **bold**.
fn inline<'a>(s: &str, size: f32, bold_all: bool) -> El<'a> {
    let mut spans: Vec<Span<'a, (), Font>> = Vec::new();
    for (i, part) in s.split('`').enumerate() {
        if i % 2 == 1 {
            spans.push(span(format!(" {part} ")).font(crate::fonts::mono()).size(size - 1.0).color(theme::slate_100()).background(theme::chip()).border(Border { radius: theme::R_S.into(), ..Default::default() }));
            continue;
        }
        for (j, piece) in part.split("**").enumerate() {
            if piece.is_empty() {
                continue;
            }
            let sp = span(piece.to_string()).color(theme::text());
            spans.push(if j % 2 == 1 {
                sp.font(BOLD).color(if warn_bold(piece) { theme::warn() } else { theme::slate_100() })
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
        col = col.push(line);
        if head {
            col = col.push(crate::ui::rule(true));
        }
    }
    col.width(Length::Fill).into()
}

/// The model's prose as light Markdown: headings, lists, tables, **bold**, `code`.
fn prose<'a>(s: &str) -> El<'a> {
    let mut col = column![].spacing(6);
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
            col = col.push(row![text("•").size(theme::FS_M).color(theme::text_3()), inline(item, 13.0, false)].spacing(8));
        } else if let Some((n, item)) = t.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) {
            col = flush_para(col, &mut para);
            col = col.push(row![text(format!("{n}.")).size(theme::FS_M).color(theme::text_3()), inline(item, 13.0, false)].spacing(6));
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
        background: Some(Background::Color(theme::card())),
        border: Border { color: line, width: 1.0, radius: crate::ui::R_CARD.into() },
        ..Default::default()
    }
}

/// `$ command`, all of it: a long line wraps and every line of a script shows. What is about
/// to run is never cut short.
fn cmd_line<'a>(cmd: &str) -> El<'a> {
    row![
        text("$").size(crate::fonts::code_size()).font(crate::fonts::mono()).color(theme::text_3()),
        container(text(cmd.to_string()).size(crate::fonts::code_size()).font(crate::fonts::mono()).color(theme::text()).wrapping(text::Wrapping::WordOrGlyph)).width(Length::Fill),
    ]
    .spacing(8)
    .into()
}

/// A saved run keeps the command in IN and its status in the heading.
fn exec_panel<'a>(tab: &'a Tab, index: usize, run: usize, e: &'a Exec) -> El<'a> {
    let (color, status, done) = match &e.state {
        ExecState::Running => (theme::info(), tr("실행 중…").to_string(), false),
        ExecState::Typed => (theme::text_2(), tr("터미널에 입력함").to_string(), false),
        // It ran to its end; whether it worked is in what it printed (no exit code is read off a screen).
        ExecState::Done { .. } => (theme::text_2(), tr("실행 완료").to_string(), true),
        ExecState::Failed(_) => (theme::err_tx(), tr("실행하지 못함").to_string(), false),
    };
    let interpret = tf("방금 실행한 `{0}` 결과를 해석하고 다음 단계를 알려줘.", &[&e.cmd]);
    // Who ran it; the command itself is said once, under IN.
    let mut head = row![
        container(text(status).size(theme::FS_S).font(crate::ui::MEDIUM).color(color)).center_y(RUN_HEAD_H),
        Space::new().width(Length::Fill),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if done {
        head = head.push(tip(
            crate::ui::labelled(None, tr("해석"), Btn::Plain, Size::S, (!tab.chat.is_working()).then(|| Message::AiSuggest(tab.id, interpret))),
            tr("AI에게 결과 해석 요청"),
            iced::widget::tooltip::Position::Top,
        ));
    }
    // What went in and what came out, each under a small grey label; both can be selected.
    let label = |s: &'static str| container(text(s).size(theme::FS_S).font(crate::fonts::mono()).color(theme::text_3())).width(crate::ui::IO_LABEL_W).center_y(crate::ui_term::output_line_h());
    let input = row![label("IN"), container(mono_sel(&e.cmd, crate::fonts::code_size(), theme::slate_100())).width(Length::Fill)];
    let out_text = match &e.state {
        ExecState::Done { output, .. } if output.trim().is_empty() => tr("(출력 없음)").to_string(),
        ExecState::Done { output, .. } => output.trim_end().to_string(),
        ExecState::Failed(err) => err.clone(),
        // Nothing out yet: the head already says where it stands.
        ExecState::Running | ExecState::Typed => String::new(),
    };
    let lines = out_text.lines().count();
    let more = lines > OUT_PREVIEW;
    let shown = if e.open || !more { out_text } else { out_text.lines().take(OUT_PREVIEW).collect::<Vec<_>>().join("\n") };
    let mut out_body = column![if e.open {
        container(crate::ui::scroll(container(mono_sel(&shown, crate::fonts::code_size(), alpha(theme::text(), 0.9))).width(Length::Fill)).height(Length::Shrink)).max_height(EXEC_OUTPUT_MAX_H).into()
    } else {
        mono_sel(&shown, crate::fonts::code_size(), alpha(theme::text(), 0.9))
    }]
    .spacing(4);
    // Opening and closing is its own link, so dragging over the output only selects.
    if more {
        let toggle = if e.open { tr("접기").to_string() } else { format!("… {}", tf("{0}줄 더", &[&(lines - OUT_PREVIEW)])) };
        out_body = out_body.push(button(text(toggle).size(theme::FS_S)).padding(0).on_press(Message::AgentToggle(tab.id, index, run)).style(|_, st| button::Style {
            text_color: if matches!(st, button::Status::Hovered | button::Status::Pressed) { theme::accent_hi() } else { theme::text_3() },
            ..Default::default()
        }));
    }
    let output = row![label("OUT"), container(out_body).width(Length::Fill)].width(Length::Fill);
    let mut col = column![head, input].spacing(2);
    if !matches!(e.state, ExecState::Running | ExecState::Typed) {
        col = col.push(output);
    }
    let (actor, ink) = if e.manual { (tr("수동"), theme::text_2()) } else { ("AI", theme::accent_hi()) };
    let mark = container(text(actor).size(theme::FS_XS).font(SEMIBOLD).color(ink)).center_y(RUN_HEAD_H);
    crate::ui::gutter_row(mark, alpha(theme::accent(), 0.8), col)
}

/// Height of a run's heading: as tall as the small button that can be in it.
pub(crate) const RUN_HEAD_H: f32 = Size::S.height();

/// Lines of output shown before expansion.
const OUT_PREVIEW: usize = 6;

fn risk_badge<'a>(r: Risk) -> El<'a> {
    let (c, label) = match r {
        Risk::Low => return Space::new().into(),
        Risk::Mid => (theme::warn(), tr("주의")),
        Risk::High => (theme::err_tx(), tr("위험")),
    };
    crate::ui::tag(label, c).into()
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
    let confirming = shell && tab.chat.run_confirm.as_deref() == Some(cmd.as_str()) && !tab.chat.is_working();
    let multiline_blocked = shell && cmd.contains('\n') && !bracketed;
    let placeholder = shell && assist::has_placeholder(&cmd);
    let insert = shell && closed && live && !multiline_blocked;
    let mut col = column![].spacing(8);
    if let Some(desc) = desc {
        col = col.push(text(desc).size(theme::FS_S).color(theme::text_2()).wrapping(text::Wrapping::WordOrGlyph));
    }
    let mut actions = row![].spacing(4).align_y(Alignment::Center);
    if shell && r != Risk::Low {
        actions = actions.push(risk_badge(r));
    }
    actions = actions.push(Space::new().width(Length::Fill));
    if confirming {
        actions = actions.push(crate::ui::labelled(None, tr("취소"), Btn::Ghost, Size::M, Some(Message::AiRunCancel(tab.id))));
    } else {
        actions = actions
            .push(tip(crate::ui::icon_face(&COPY, Btn::Ghost, Size::M, Some(Message::AiCopy(cmd.clone()))), tr("복사"), iced::widget::tooltip::Position::Top))
            .push(tip(
                crate::ui::icon_face(&PENCIL, Btn::Ghost, Size::M, insert.then(|| Message::TermInsert(cmd.clone()))),
                tr("터미널 입력창에 붙여넣기 (수정 후 실행)"),
                iced::widget::tooltip::Position::Top,
            ));
    }
    actions = actions.push(run_button(tab, index, &cmd, can_run && !placeholder, multiline_blocked, placeholder, guard));
    col = col.push(cmd_line(&cmd)).push(actions);
    if confirming {
        let msg = if tab.env == crate::hosts::Env::Prod {
            tf("운영 서버({0})에 영향을 줄 수 있는 명령어입니다. 실행하시겠습니까?", &[&tab.display_name()])
        } else {
            tr("되돌리기 어려운 명령어입니다. 실행하시겠습니까?").to_string()
        };
        col = col.push(container(text(msg).size(theme::FS_S).color(theme::warn())).padding([8, 11]).width(Length::Fill).style(crate::ui::notice(theme::warn())));
    }
    // Asking is said by the notice inside; the card only firms its edge.
    let border = if confirming { theme::line_2() } else { theme::line() };
    container(col).padding(Padding { top: 10.0, right: 8.0, bottom: 8.0, left: 14.0 }).width(Length::Fill).style(cmd_card_style(border)).into()
}

/// Run = insert + Enter. A risky command first turns the button into "click again to run".
#[allow(clippy::too_many_arguments)]
fn run_button<'a>(tab: &'a Tab, index: usize, cmd: &str, enabled: bool, multiline_blocked: bool, placeholder: bool, guard: bool) -> El<'a> {
    // While a reply is still coming in, or a command is running, there is nothing to press yet
    // (the assistant may be about to run this very command).
    if tab.chat.is_working() {
        return Space::new().into();
    }
    let msg = enabled.then(|| Message::AiRun(tab.id, index, cmd.to_string()));
    if enabled && tab.chat.run_confirm.as_deref() == Some(cmd) {
        let label = if tab.env == crate::hosts::Env::Prod { tr("운영 실행") } else { tr("한 번 더 눌러 실행") };
        let b = crate::ui::labelled(None, label, Btn::Plain, Size::M, msg).style(|t, st| {
            let s = crate::controls::btn_style(Btn::Primary, Size::M)(t, st);
            let deep = matches!(st, button::Status::Hovered | button::Status::Pressed);
            button::Style { background: Some(Background::Color(if deep { alpha(theme::warn(), 0.85) } else { theme::warn() })), ..s }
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
    // The newest suggestion is what the eye is after; older ones step back.
    let newest = tab.chat.turns.iter().rposition(|t| !t.hidden && t.role == Role::Assistant) == Some(index);
    let b = crate::ui::labelled(Some(&crate::icons::PLAY), tr("실행"), if newest { Btn::Primary } else { Btn::Plain }, Size::M, msg);
    container(tip(b, tip_text, iced::widget::tooltip::Position::Top)).id(RUN_BTN).into()
}

fn error_card<'a>(id: TabId, e: &'a str) -> El<'a> {
    container(
        column![
            plain(e, crate::fonts::SANS, theme::FS_S, 17.0, theme::err_tx()),
            row![btn(tr("다시 시도"), Btn::Plain, Some(Message::AiRetry(id))), btn(tr("AI 설정"), Btn::Ghost, Some(Message::AiSettingsOpen))]
                .spacing(6),
        ]
        .spacing(8),
    )
    .padding(14)
    .style(|_| container::Style {
        background: Some(Background::Color(alpha(theme::err(), 0.06))),
        border: Border { color: theme::line(), width: 1.0, radius: crate::ui::R_CARD.into() },
        ..Default::default()
    })
    .into()
}

/// One card: optional attachment, the text box, then `Return ↵ 전송 · send`.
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
    crate::controls::area(content, placeholder, ADV_EDITOR_H, on)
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
    let toggle = crate::ui::labelled(Some(if s.advanced_open { &CHEVRON_DOWN } else { &CHEVRON_RIGHT }), title, Btn::Link, Size::M, Some(Message::AiSettingsAdvanced));
    if !s.advanced_open {
        return column![toggle, muted(tr("프록시·호환 서버용: 요청 경로, 키 전달 방식, 추가 헤더, 최대 토큰, temperature, 추가 JSON"))].spacing(2).into();
    }
    let label = |t: &str| text(t.to_string()).size(theme::FS_S).color(theme::text_2());
    let input = |placeholder: &str, value: &str, f: AdvField| {
        code_field(placeholder, value).on_input(move |v| Message::AiSettingsAdv(f, v))
    };
    let default_chat = match p.format {
        Format::Anthropic => "/v1/messages",
        Format::OpenAi => "/v1/chat/completions",
    };
    let auths: Vec<AuthChoice> = AuthStyle::ALL.iter().map(|&x| AuthChoice(x, p.format)).collect();
    let mut auth_row = row![
        picker(auths, Some(AuthChoice(a.auth, p.format)), |c: AuthChoice| Message::AiSettingsAuth(c.0))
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
        mono(format!("GET {}", models_url(p)), theme::FS_XS, theme::text_3()),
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
        col = col.push(text(format!("✗ {e}")).size(theme::FS_S).color(theme::err_tx()));
    }
    col.into()
}

fn key_status_text(s: &Settings) -> (String, Color) {
    match s.key_status.get(s.selected).copied().unwrap_or(KeySource::None) {
        KeySource::Keychain => (tr("키체인에 저장됨").into(), theme::ok()),
        KeySource::Env => (tr("환경 변수에서 읽음 (읽기 전용)").into(), theme::text_2()),
        KeySource::None if s.profile().is_local() => (tr("키 없음 · 로컬 서버는 선택 사항").into(), theme::text_3()),
        KeySource::None => (tr("키 없음").into(), theme::warn()),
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

/// A row of the model drop-down.
#[derive(Clone, PartialEq)]
enum ModelChoice {
    Type,
    Id(String),
}
impl std::fmt::Display for ModelChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Type => tr("직접 입력…"),
            Self::Id(id) => id,
        })
    }
}

pub(crate) const MODEL_FIELD: &str = "ai-model-field";
pub(crate) const MODEL_PICKER: &str = "ai-model-picker";

/// The model id: typed until a list is loaded, then picked from it. Only one of the two is
/// shown, and it takes all the room the row has.
fn model_control(s: &Settings) -> El<'_> {
    let model = &s.profile().model;
    if s.models.is_empty() {
        return code_field("model id", model).id(MODEL_FIELD).on_input(Message::AiSettingsModel).into();
    }
    // First, as a list can run to hundreds; then an id in use that the server does not list.
    let unlisted = (!model.is_empty() && !s.models.contains(model)).then_some(model);
    let choices = std::iter::once(ModelChoice::Type).chain(unlisted.into_iter().chain(&s.models).cloned().map(ModelChoice::Id)).collect();
    let selected = (!model.is_empty()).then(|| ModelChoice::Id(model.clone()));
    let picker = picker(choices, selected, |c| match c {
        ModelChoice::Type => Message::AiSettingsTypeModel,
        ModelChoice::Id(id) => Message::AiSettingsModel(id),
    });
    container(picker.placeholder(tr("모델 선택")).width(Length::Fill)).id(MODEL_PICKER).width(Length::Fill).into()
}

pub fn settings_page(s: &Settings) -> El<'_> {
    let p = s.profile();
    let list = s.draft.profiles.iter().enumerate().fold(column![muted(tr("AI 프로필"))].spacing(4), |col, (i, prof)| {
        let sel = i == s.selected;
        let using = prof.id == s.draft.active;
        col.push(
            button(
                column![
                    row![text(prof.name.clone()).size(theme::FS_M).font(crate::ui::MEDIUM)].extend(using.then(|| text(tr("사용 중")).size(theme::FS_XS).color(theme::ok()).into())).spacing(6).align_y(Alignment::Center),
                    text(prof.format.label()).size(theme::FS_S).color(theme::text_3()),
                ]
                .spacing(2),
            )
            .width(Length::Fill)
            .padding([7, 10])
            .on_press(Message::AiSettingsSelect(i))
            .style(crate::ui::row_style(sel, crate::ui::R_ROW)),
        )
    });
    let list = list.push(crate::ui::icon_text_btn(&PLUS, tr("프로필 추가"), Btn::Ghost, Some(Message::AiSettingsAdd)));

    let (key_text, key_color) = key_status_text(s);
    let formats = [FormatChoice(Format::Anthropic), FormatChoice(Format::OpenAi)];
    let model_row = row![
        model_control(s),
        btn(if s.busy { tr("불러오는 중…") } else { tr("목록 불러오기") }, Btn::Plain, (!s.busy).then_some(Message::AiSettingsFetch(false))),
    ]
    .spacing(8);
    let status: El<'_> = match &s.status {
        Some(Ok(m)) => row![crate::icons::tinted(&CHECK, 12.0, theme::ok()), text(m.clone()).size(theme::FS_S).color(theme::ok())].spacing(6).align_y(Alignment::Center).into(),
        Some(Err(e)) => row![crate::icons::tinted(&X, 12.0, theme::err_tx()), text(e.clone()).size(theme::FS_S).color(theme::err_tx())].spacing(6).align_y(Alignment::Center).into(),
        None => Space::new().into(),
    };
    let form = column![
        field(tr("이름"), crate::ui::field("", &p.name).on_input(Message::AiSettingsName).into()),
        field(
            tr("API 형식"),
            picker(formats.to_vec(), Some(FormatChoice(p.format)), |f: FormatChoice| Message::AiSettingsFormat(f.0)).width(Length::Fill).into()
        ),
        note(muted(match p.format {
            Format::Anthropic => tr("Claude와 Anthropic 호환 서버 (DeepSeek, 프록시 등)"),
            Format::OpenAi => tr("OpenAI, Ollama, vLLM, LiteLLM, OpenRouter, Azure 등 호환 서버"),
        })),
        field(
            "Base URL",
            code_field(p.format.default_base(), &p.base_url).on_input(Message::AiSettingsBase).into()
        ),
        note(mono(format!("POST {}", chat_url(p)), theme::FS_XS, theme::text_3())),
        field(tr("API 키"), row![
            crate::ui::field(tr("새 키 입력"), s.key_input.as_str()).on_input(Message::AiSettingsKey).on_submit(Message::AiSettingsSaveKey).secure(true),
            btn(tr("키 저장"), Btn::Plain, (!s.key_input.is_empty()).then_some(Message::AiSettingsSaveKey)),
            btn(tr("키 삭제"), Btn::Ghost, (s.key_status.get(s.selected) == Some(&KeySource::Keychain)).then_some(Message::AiSettingsDeleteKey)),
        ]
        .spacing(8)
        .into()),
        note(text(key_text).size(theme::FS_S).color(key_color).into()),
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
        btn(tr("이 프로필 사용"), Btn::Plain, (p.id != s.draft.active).then_some(Message::AiSettingsUse)),
        btn(tr("프로필 삭제"), Btn::Plain, (s.draft.profiles.len() > 1).then_some(Message::AiSettingsRemove)),
    ]
    .spacing(8);

    column![
        row![ai_tile(), text(tr("AI 연결 설정")).size(theme::FS_L).font(SEMIBOLD)].spacing(10).align_y(Alignment::Center),
        row![
            container(crate::ui::scroll(list)).width(190).height(Length::Fill),
            column![container(crate::ui::scroll(container(form).padding(Padding::ZERO.right(12.0)))).height(Length::Fill), actions].spacing(8).width(Length::Fill),
        ]
        .spacing(16)
        .height(Length::Fill),
    ]
    .spacing(12)
    .height(Length::Fill)
    .into()
}
